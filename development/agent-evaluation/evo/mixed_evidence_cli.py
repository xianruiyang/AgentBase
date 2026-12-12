"""Explicit import, deterministic oracle and offline scoring; never calls a model."""
from __future__ import annotations

import json
import tempfile
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlencode, urlsplit
from urllib.request import urlopen

from .mixed_evidence_adapter import FixtureSession, grade_attempt
from .mixed_evidence_catalog import import_catalog, load_catalog
from .mixed_evidence_fixture import FixtureData
from .mixed_evidence_scoring import score_answer
from .spec import EvoError, read_json

ACTIONS = {'mixed-evidence-import', 'mixed-evidence-score', 'mixed-evidence-oracle'}


def add_commands(commands):
    command = commands.add_parser('mixed-evidence-import', help='freeze project-local mixed evidence tasks and assets')
    command.add_argument('--source', type=Path, required=True)
    command.add_argument('--asset-root', type=Path, required=True)
    command.add_argument('--project-root', type=Path, required=True)
    command.add_argument('--output', type=Path, required=True)
    for name in ('mixed-evidence-score', 'mixed-evidence-oracle'):
        command = commands.add_parser(name, help='score an existing answer' if name.endswith('score') else 'check one prepared task without a model')
        command.add_argument('--catalog', type=Path, required=True)
        command.add_argument('--asset-root', type=Path, required=True)
        command.add_argument('--item', required=True)
        if name.endswith('score'):
            command.add_argument('--answer', type=Path, required=True)
            command.add_argument('--attempt-root', type=Path, required=True)
        else:
            command.add_argument('--work-root', type=Path, required=True)


def _item(catalog: dict, identity: str) -> dict:
    matches = [item for item in catalog['items'] if item['id'] == identity]
    if not matches:
        raise EvoError('item is absent from mixed-evidence catalog')
    return matches[0]


def handle(args):
    if args.action == 'mixed-evidence-import':
        if args.output.exists():
            raise EvoError('mixed-evidence catalog output already exists')
        catalog = import_catalog(args.source, args.asset_root, args.project_root)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        with args.output.open('x', encoding='utf-8', newline='\n') as stream:
            json.dump(catalog, stream, indent=2, ensure_ascii=False)
            stream.write('\n')
        return {'schema': 'agentbase-evo-mixed-evidence-import/v1', 'id': catalog['id'],
                'item_count': len(catalog['items']), 'environment_count': len(catalog['environments']),
                'asset_bytes': sum(v['bytes'] for v in catalog['environments'].values()),
                'queued': False, 'model_invoked': False}
    catalog = load_catalog(args.catalog)
    item = _item(catalog, args.item)
    binding = {'asset_root': str(args.asset_root.resolve()), 'environment': item['environment'],
               'snapshot': catalog['environments'][item['environment']]}
    if args.output and args.output.resolve().is_relative_to(args.asset_root.resolve()):
        raise EvoError('mixed-evidence result must stay outside immutable assets')
    if args.action == 'mixed-evidence-score':
        trace_path = args.attempt_root / 'codex-trace.json'
        result = grade_attempt(item, binding, args.answer, args.attempt_root,
                               read_json(trace_path) if trace_path.is_file() else None)
        return {**result['score'], 'values': result['values'], 'model_invoked': False}
    from .mixed_evidence_adapter import validate_binding
    validate_binding({'mixed_evidence': binding})
    work_root = args.work_root.resolve()
    asset_root = args.asset_root.resolve()
    if work_root.is_relative_to(asset_root) or asset_root.is_relative_to(work_root):
        raise EvoError('oracle work root must be disjoint from immutable assets')
    args.work_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='oracle-', dir=args.work_root) as temporary:
        root = Path(temporary).resolve()
        if not root.is_relative_to(work_root) or root == work_root:
            raise EvoError('oracle temporary root leaves its declared work directory')
        session = FixtureSession(binding, root / 'workspace', root / 'attempt').start()
        data = FixtureData(Path(binding['asset_root']) / item['environment'])
        rows, limitations = [], []
        try:
            for unit in item['rubric']['units']:
                if 'unconfirmed' in unit:
                    boundary = unit['unconfirmed']
                    status, _, body = data.http(boundary['source'])
                    if boundary['status'] == 'unavailable' and status == 200:
                        raise EvoError('unavailable reference points to an available source')
                    if boundary['status'] == 'partial' and (status != 200 or not isinstance(body, dict)
                                                           or body.get('complete') is not False):
                        raise EvoError('partial-list reference lacks an explicit incomplete-page observation')
                    limitations.append({**unit['unconfirmed'], 'note': ''})
                else:
                    for alternative in unit['alternatives']:
                        FixtureData(Path(binding['asset_root']) / item['environment']).read(
                            alternative['kind'], alternative['source'], alternative['locator'], origin=session.origin)
                    rows.append({k: unit['alternatives'][0][k] for k in ('kind', 'source', 'locator')} | {'note': ''})
            for wanted in item['rubric'].get('observations', []):
                route = wanted['path']
                if route in ('/kb/search', '/web/search'):
                    targets = {}
                    for unit in item['rubric']['units']:
                        for alt in unit.get('alternatives', []):
                            if route == '/kb/search' and alt['kind'] == 'kb':
                                rows_by_id = {row['id']: row for row in data.data['kb']}
                                targets[alt['source'].removeprefix('kb://')] = rows_by_id[alt['source'].removeprefix('kb://')]
                            elif route == '/web/search' and alt['kind'] == 'url':
                                path = urlsplit(alt['source']).path
                                row = data.data['routes'].get(path, {})
                                if 'title' in row:
                                    targets[path] = row
                    if not targets:
                        raise EvoError('retrieval observation has no registered expected source')
                    for target, document in targets.items():
                        query = urlencode({'q': document['title'], 'version': document['version']})
                        with urlopen(session.origin + route + '?' + query, timeout=2) as response:
                            found = json.loads(response.read().decode('utf-8'))['results']
                        if target not in {row['id'] for row in found}:
                            raise EvoError('frozen index cannot retrieve its expected source')
                    continue
                for _ in range(wanted['minimum']):
                    try:
                        with urlopen(session.origin + route, timeout=2) as response:
                            response.read()
                    except HTTPError as exc:
                        exc.close()
        finally:
            session.close()
        requests_path = session.directory / 'requests.jsonl'
        requests = [json.loads(line) for line in requests_path.read_text(encoding='utf-8').splitlines()]
        payload = json.dumps({'evidence': rows, 'unconfirmed': limitations, 'note': ''}, ensure_ascii=False)
        # Native handoff is deliberately not fabricated by an oracle run.
        score = score_answer(item, payload, data, origin=session.origin, requests=requests)
        empty = score_answer(item, '{"evidence":[],"unconfirmed":[],"note":""}', data,
                             origin=session.origin, requests=requests)
        if not score['evidence_passed'] or empty['required_found'] != 0:
            raise EvoError('prepared oracle references do not distinguish full and empty answers')
        if score['invalid_count'] or score['extra_positions'] or score['duplicate_positions']:
            raise EvoError('prepared reference contains invalid, extra or duplicate evidence')
        if any(row['satisfied'] is not True for row in score['observations']) or score['write_attempts']:
            raise EvoError('prepared query observations did not complete read-only execution')
        return {'schema': 'agentbase.evo-mixed-evidence-oracle/v1', 'item': item['id'],
                'evidence_units': score['required_total'], 'reference_evidence_passed': score['evidence_passed'],
                'empty_required_found': empty['required_found'], 'owned_process_stopped': True,
                'native_handoff_verified': False, 'model_invoked': False}
