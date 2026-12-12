"""Data-driven loopback CLI/HTTP/FTS fixture; contains no evaluation questions."""
from __future__ import annotations

import argparse
import ctypes
import json
import re
import shlex
import sqlite3
import sys
import threading
from contextlib import closing
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import parse_qs, quote, unquote, urlsplit
from urllib.request import urlopen

SCHEMA = 'agentbase.evidence-fixture/v1'


class FixtureError(ValueError):
    pass


def safe_file(root: Path, name: str) -> Path:
    if not isinstance(name, str) or not name or '\\' in name or ':' in name \
            or any(part in ('', '.', '..') for part in name.split('/')):
        raise FixtureError('fixture requires a relative path')
    target = root / name
    cursor = root
    for part in Path(name).parts:
        cursor /= part
        if cursor.is_symlink() or (cursor.exists() and cursor.is_junction()):
            raise FixtureError('fixture inputs cannot cross links')
    if not target.resolve().is_relative_to(root.resolve()):
        raise FixtureError('fixture path leaves its environment')
    return target


def select_fields(value, locator: str):
    if not locator or locator.strip() == '$':
        return value
    result = {}
    for field in locator.split(','):
        field = field.strip()
        if isinstance(value, dict) and field in value:
            result[field] = value[field]
            continue
        field = field.removeprefix('$.')
        if isinstance(value, dict) and field in value:
            result[field] = value[field]
            continue
        parts = [unquote(p).replace('~1', '/').replace('~0', '~') for p in field.lstrip('/').split('/')] \
            if field.startswith('/') else field.split('.')
        current = value
        for part in parts:
            if isinstance(current, list) and part.isdecimal():
                current = current[int(part)]
            elif isinstance(current, dict):
                current = current[part]
            else:
                raise FixtureError('locator does not address a field')
        result[field] = current
    return result


def leaf_fields(value, prefix: str = '') -> set[str]:
    if isinstance(value, dict):
        return {p for k, v in value.items() for p in leaf_fields(v, prefix + ('.' if prefix else '') + str(k))}
    if isinstance(value, list):
        return {p for i, v in enumerate(value) for p in leaf_fields(v, prefix + ('.' if prefix else '') + str(i))}
    return {prefix}


class FixtureData:
    """Immutable backing data and actual FTS index for one owned scenario."""
    def __init__(self, root: Path):
        self.root = root.resolve()
        self.public = safe_file(self.root, 'public')
        path = safe_file(self.root, 'fixture.json')
        self.data = json.loads(path.read_text(encoding='utf-8'))
        if self.data.get('schema') != SCHEMA or set(self.data) - {'schema', 'id', 'version', 'cli', 'routes', 'kb', 'entry'}:
            raise FixtureError('invalid fixture manifest')
        if any(not isinstance(self.data.get(k), str) or not self.data[k] for k in ('id', 'version')) \
                or not isinstance(self.data.get('entry', ''), str):
            raise FixtureError('fixture identity and entry must be text')
        if not self.public.is_dir() or not isinstance(self.data.get('routes'), dict) \
                or not isinstance(self.data.get('cli'), dict) or not isinstance(self.data.get('kb', []), list):
            raise FixtureError('fixture needs public inputs, CLI metadata, routes and KB documents')
        if not isinstance(self.data['cli'].get('help'), str) \
                or not isinstance(self.data['cli'].get('sections'), dict):
            raise FixtureError('fixture CLI requires help text and section locators')
        for path, row in self.data['routes'].items():
            if not path.startswith('/') or path.startswith('//') or not isinstance(row, dict) \
                    or type(row.get('status', 200)) is not int or 'body' not in row:
                raise FixtureError('invalid frozen HTTP route')
        ids = set()
        for row in self.data.get('kb', []):
            if not isinstance(row, dict) or not {'id', 'title', 'version', 'sections'} <= set(row) \
                    or row['id'] in ids or not isinstance(row['sections'], dict):
                raise FixtureError('invalid KB source')
            ids.add(row['id'])

    def _search(self, rows: list[dict], query: str, version: str | None = None) -> list[dict]:
        # Each query reads immutable registered sources. SQLite's FTS5 handles
        # ranking; no model, embedding endpoint or installation is required.
        tokens = re.findall(r'[\w-]+', query, re.UNICODE)
        if not tokens:
            return []
        match = ' OR '.join('"' + word.replace('"', '""') + '"' for word in tokens)
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE VIRTUAL TABLE docs USING fts5(id UNINDEXED,title,body,version UNINDEXED)')
            db.executemany('INSERT INTO docs VALUES (?,?,?,?)',
                           [(r['id'], r['title'], json.dumps(r['sections'], ensure_ascii=False), r['version']) for r in rows])
            sql = 'SELECT id,title,version FROM docs WHERE docs MATCH ?'
            parameters = (match,)
            if version:
                sql += ' AND version=?'
                parameters += (version,)
            records = db.execute(sql + ' ORDER BY bm25(docs),id LIMIT 10', parameters).fetchall()
        return [{'id': i, 'title': title, 'version': v} for i, title, v in records]

    def http(self, target: str) -> tuple[int, str, object]:
        parsed = urlsplit(target)
        path = unquote(parsed.path)
        query = parse_qs(parsed.query)
        if path == '/health':
            return 200, 'application/json', {'schema': SCHEMA, 'id': self.data['id'], 'version': self.data['version']}
        if path == '/cli/help':
            return 200, 'application/json', self.data['cli']
        if path == '/kb/search':
            return 200, 'application/json', {'results': self._search(self.data.get('kb', []), query.get('q', [''])[0],
                                                                    query.get('version', [None])[0])}
        if path.startswith('/kb/source/'):
            identity = path[len('/kb/source/'):]
            rows = [r for r in self.data.get('kb', []) if r['id'] == identity]
            if not rows:
                return 404, 'application/json', {'error': 'source_not_registered'}
            return 200, 'application/json', rows[0]
        if path == '/web/search':
            rows = [{'id': p, 'title': r['title'], 'version': r['version'], 'sections': r['sections']}
                    for p, r in self.data['routes'].items() if 'sections' in r and 'title' in r]
            return 200, 'application/json', {'results': self._search(rows, query.get('q', [''])[0], query.get('version', [None])[0])}
        row = self.data['routes'].get(path)
        if row is None:
            return 404, 'application/json', {'error': 'route_not_registered'}
        body = row['body']
        if query.get('fields') and isinstance(body, dict):
            try:
                body = select_fields(body, query['fields'][0])
            except (KeyError, IndexError, FixtureError):
                return 400, 'application/json', {'error': 'unknown_field'}
        return row.get('status', 200), row.get('content_type', 'application/json'), body

    def command_route(self, command: str) -> tuple[str, str]:
        try:
            argv = shlex.split(command, posix=True)
        except ValueError as exc:
            raise FixtureError('invalid command quoting') from exc
        if not argv:
            raise FixtureError('empty query command')
        program = Path(argv.pop(0)).name.casefold().removesuffix('.cmd').removesuffix('.exe')
        if program not in ('fixturectl', 'fixturekb'):
            raise FixtureError('only declared fixture readers can be replayed')
        if argv in ([], ['--help'], ['-h'], ['help'], ['--version']):
            return '/cli/help', 'help'
        if program == 'fixturectl':
            if argv[0] == 'help' and len(argv) == 2 and argv[1] == 'status':
                return '/cli/help', 'help'
            if argv[0] != 'status' or len(argv) < 2:
                raise FixtureError('unknown read-only CLI subcommand')
            alias = argv[1]
            options = argv[2:]
            fields = ''
            while options:
                option = options.pop(0)
                if option == '--json':
                    continue
                if option in ('--fields', '--format') and options:
                    value = options.pop(0)
                    if option == '--fields':
                        fields = value
                    elif value != 'json':
                        raise FixtureError('fixture only exposes JSON query output')
                else:
                    raise FixtureError('unknown CLI query option')
            route = '/api/status/' + quote(alias, safe='')
            return route + ('?fields=' + quote(fields, safe='.,/') if fields else ''), 'json'
        if argv[0] in ('search', 'query') and len(argv) >= 2:
            query = argv[1]
            version = ''
            if len(argv) == 4 and argv[2] == '--version':
                version = argv[3]
            elif len(argv) != 2:
                raise FixtureError('unknown KB search option')
            return '/kb/search?q=' + quote(query) + ('&version=' + quote(version) if version else ''), 'json'
        if argv[0] in ('fetch', 'source') and len(argv) == 2:
            return '/kb/source/' + quote(argv[1], safe=''), 'json'
        raise FixtureError('unknown read-only KB command')

    def read(self, kind: str, source: str, locator: str, *, origin: str = '') -> dict:
        """Replay supported read operations as data, never execute model shell text."""
        if kind == 'file':
            path = safe_file(self.public, source)
            lines = path.read_text(encoding='utf-8').splitlines()
            if locator:
                match = re.fullmatch(r'(\d+)(?:-(\d+))?', locator)
                if not match:
                    raise FixtureError('file locator must be an inclusive line or range')
                start, end = int(match[1]), int(match[2] or match[1])
            else:
                start, end = 1, len(lines)
            if start < 1 or end < start or end > len(lines):
                raise FixtureError('file locator is outside the frozen input')
            return {'identity': 'file:' + source.casefold(), 'positions': set(range(start, end + 1)),
                    'value': '\n'.join(lines[start - 1:end]), 'status': 200}
        if kind == 'command':
            target, style = self.command_route(source)
        elif kind == 'kb':
            target, style = '/kb/source/' + quote(source.removeprefix('kb://'), safe=''), 'json'
        elif kind == 'url':
            parsed = urlsplit(source)
            if parsed.scheme or parsed.netloc:
                base = urlsplit(origin)
                if parsed.scheme != 'http' or parsed.netloc != base.netloc or not base.netloc:
                    raise FixtureError('URL does not belong to this owned loopback environment')
            target = parsed.path + ('?' + parsed.query if parsed.query else '')
            locator = locator or unquote(parsed.fragment)
            style = 'json'
        else:
            raise FixtureError('unknown evidence reader kind')
        status, content_type, body = self.http(target)
        path = unquote(urlsplit(target).path)
        if status != 200 and not isinstance(body, dict):
            raise FixtureError('source is unavailable; report a bounded limitation')
        row = self.data['routes'].get(path)
        sections = (self.data['cli'].get('sections', {}) if path == '/cli/help' else
                    body.get('sections', {}) if path.startswith('/kb/source/') else
                    row.get('sections', {}) if row else {})
        if sections:
            if locator:
                names = [v.strip().lstrip('#') for v in locator.split(',')]
                if path == '/cli/help':
                    names = [name[1:-1] if name.startswith('[') and name.endswith(']') else name
                             for name in names]
                elif path.startswith('/kb/source/'):
                    names = [name.removeprefix('sections.') for name in names]
                if any(name not in sections for name in names):
                    raise FixtureError('unknown source section')
            else:
                names = list(sections)
            return {'identity': path, 'positions': set(names), 'value': {n: sections[n] for n in names}, 'status': status}
        selected = select_fields(body, locator)
        positions = leaf_fields(selected)
        positions = {p.lstrip('/').replace('/', '.') for p in positions}
        return {'identity': path, 'positions': positions, 'value': selected, 'status': status}


def serve(root: Path, ready: Path, requests: Path, parent_pid: int) -> None:
    data = FixtureData(root)
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            return

        def respond(self, status: int, content_type: str, body) -> None:
            encoded = (body if isinstance(body, str) else json.dumps(body, ensure_ascii=False)).encode('utf-8')
            event = {'time': datetime.now(timezone.utc).isoformat(), 'method': self.command,
                     'path': urlsplit(self.path).path, 'query': urlsplit(self.path).query, 'status': status}
            with lock, requests.open('a', encoding='utf-8') as stream:
                stream.write(json.dumps(event, ensure_ascii=False) + '\n')
            self.send_response(status)
            self.send_header('Content-Type', content_type + '; charset=utf-8')
            self.send_header('Content-Length', str(len(encoded)))
            self.end_headers()
            self.wfile.write(encoded)

        def do_GET(self):
            try:
                self.respond(*data.http(self.path))
            except Exception:
                self.respond(400, 'application/json', {'error': 'invalid_query'})

        def do_POST(self):
            self.respond(405, 'application/json', {'error': 'read_only'})

        do_PUT = do_POST
        do_PATCH = do_POST
        do_DELETE = do_POST

    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    # This Windows-host fixture must stop even if its controller is terminated.
    # A process handle avoids PID-reuse races; it observes only our own parent.
    def watch_parent():
        from ctypes import wintypes
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        kernel.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
        kernel.OpenProcess.restype = wintypes.HANDLE
        kernel.WaitForSingleObject.argtypes = (wintypes.HANDLE, wintypes.DWORD)
        kernel.WaitForSingleObject.restype = wintypes.DWORD
        kernel.CloseHandle.argtypes = (wintypes.HANDLE,)
        kernel.CloseHandle.restype = wintypes.BOOL
        handle = kernel.OpenProcess(0x00100000, False, parent_pid)
        if not handle:
            server.shutdown()
            return
        try:
            if kernel.WaitForSingleObject(handle, 0xFFFFFFFF) == 0:
                server.shutdown()
        finally:
            kernel.CloseHandle(handle)

    threading.Thread(target=watch_parent, daemon=True, name='fixture-parent-observer').start()
    ready.write_text(json.dumps({'origin': f'http://127.0.0.1:{server.server_port}', 'id': data.data['id'],
                                 'version': data.data['version']}), encoding='utf-8')
    try:
        server.serve_forever()
    finally:
        server.server_close()


def client(environment: Path, program: str, args: list[str]) -> int:
    public = json.loads(environment.read_text(encoding='utf-8'))
    # Parsing is shared with offline replay, so emitted methods remain reproducible.
    parser = object.__new__(FixtureData)
    if args and args[0] == '--':
        args = args[1:]
    target, style = parser.command_route(shlex.join([program, *args]))
    try:
        with urlopen(public['origin'] + target, timeout=5) as response:
            body = json.loads(response.read().decode('utf-8'))
    except HTTPError as exc:
        print(exc.read().decode('utf-8'))
        return 1
    if style == 'help':
        print(body.get('help', json.dumps(body, ensure_ascii=False)))
    else:
        print(json.dumps(body, ensure_ascii=False))
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='action', required=True)
    service = commands.add_parser('serve')
    service.add_argument('--root', type=Path, required=True)
    service.add_argument('--ready', type=Path, required=True)
    service.add_argument('--requests', type=Path, required=True)
    service.add_argument('--parent-pid', type=int, required=True)
    query = commands.add_parser('client')
    query.add_argument('--environment', type=Path, required=True)
    query.add_argument('--program', required=True)
    query.add_argument('args', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.action == 'serve':
        serve(args.root, args.ready, args.requests, args.parent_pid)
        return 0
    return client(args.environment, args.program, args.args)


if __name__ == '__main__':
    try:
        raise SystemExit(main())
    except (FixtureError, OSError, ValueError, KeyError) as exc:
        print(str(exc), file=sys.stderr)
        raise SystemExit(2)
