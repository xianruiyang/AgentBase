"""Model-facing projection, owned fixture lifecycle and recoverable grading."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path
from urllib.request import urlopen

from .code_reading_catalog import snapshot_inventory
from .mixed_evidence_catalog import relative_path
from .mixed_evidence_fixture import FixtureData
from .mixed_evidence_scoring import score_answer
from .spec import EvoError, read_json


def validate_binding(runtime: dict, project_root: Path | None = None) -> dict:
    value = runtime.get('mixed_evidence')
    if not isinstance(value, dict) or set(value) != {'asset_root', 'environment', 'snapshot'}:
        raise EvoError('mixed-evidence binding needs asset_root, environment and snapshot')
    raw_root = Path(value['asset_root'])
    if not raw_root.is_absolute() or raw_root.is_symlink() or raw_root.is_junction():
        raise EvoError('mixed-evidence asset root must be an absolute regular project directory')
    root = raw_root.resolve()
    if project_root and not root.is_relative_to(project_root.resolve()):
        raise EvoError('mixed-evidence fixture data must remain inside the project')
    target = relative_path(root, value['environment'])
    if snapshot_inventory(target) != value['snapshot']:
        raise EvoError('mixed-evidence frozen environment changed; create a new catalog')
    FixtureData(target)
    return {**value, 'asset_root': str(root)}


def environment_path(binding: dict) -> Path:
    return relative_path(Path(binding['asset_root']), binding['environment'])


def answer_schema() -> dict:
    evidence = {'type': 'object', 'properties': {
        'kind': {'type': 'string', 'enum': ['file', 'url', 'command', 'kb']},
        'source': {'type': 'string'}, 'locator': {'type': 'string'}, 'note': {'type': 'string'},
    }, 'required': ['kind', 'source', 'locator', 'note'], 'additionalProperties': False}
    limitation = {'type': 'object', 'properties': {
        'source': {'type': 'string'}, 'status': {'type': 'string', 'enum': ['unavailable', 'partial', 'unknown']},
        'note': {'type': 'string'},
    }, 'required': ['source', 'status', 'note'], 'additionalProperties': False}
    return {'type': 'object', 'properties': {
        'evidence': {'type': 'array', 'items': evidence}, 'unconfirmed': {'type': 'array', 'items': limitation},
        'note': {'type': 'string'},
    }, 'required': ['evidence', 'unconfirmed', 'note'], 'additionalProperties': False}


def subject_prompt(item: dict, binding: dict, entry: Path) -> str:
    return (item['prompt'].rstrip() + '\n\n'
            f'本题资料入口：{entry}\n'
            f'文件资料根：{environment_path(binding) / "public"}，文件定位相对该根。'
            '其余资料由入口列出的本次只读服务和查询工具提供。\n'
            '返回一个 JSON：evidence 为证据数组，每项只有 kind/source/locator/note。'
            'kind=file 时 source 是相对文件路径，locator 是包含首尾的行号或起止行；'
            'kind=url 时 source 是本次服务 URL 或相对路由，locator 是章节锚点或 JSON 字段路径；'
            'kind=command 时 source 是入口提供的 fixturectl/fixturekb 查询命令，locator 是 help 章节或所需 JSON 字段；'
            '网页或 API 的读取方法用 kind=url 给出 URL 与章节/字段，实际查询工具由你选择。'
            'kind=kb 时 source 是来源 ID，locator 是原文章节。多个字段用逗号分隔。'
            'note 只作可选简短导航，空字符串有效，不要求算法或设计分析。'
            'unconfirmed 为确有缺口时的 source/status/note 数组，status 为 unavailable/partial/unknown；'
            '顶层 note 仅留必要的共享限制，没有则为空。只返回所问证据，格式中不包含参考答案。')


class FixtureSession:
    def __init__(self, binding: dict, workspace: Path, attempt: Path):
        self.binding = binding
        self.workspace = workspace
        self.attempt = attempt
        self.process = None
        self.output = None
        self.origin = ''
        self.directory = attempt / 'mixed-evidence'
        self.public_directory = workspace / '.agentbase' / 'mixed-evidence'
        self.bin = self.public_directory / 'bin'
        self.entry = self.public_directory / 'entry.md'

    def start(self) -> 'FixtureSession':
        self.directory.mkdir(parents=True, exist_ok=True)
        self.bin.mkdir(parents=True, exist_ok=True)
        ready = self.directory / 'ready.json'
        if ready.exists():
            raise EvoError('fixture readiness already exists for this attempt; use result recovery')
        script = Path(__file__).with_name('mixed_evidence_fixture.py')
        self.output = (self.directory / 'service-output.txt').open('w', encoding='utf-8')
        self.process = subprocess.Popen([sys.executable, '-X', 'utf8', str(script), 'serve', '--root',
                                         str(environment_path(self.binding)), '--ready', str(ready),
                                         '--requests', str(self.directory / 'requests.jsonl'),
                                         '--parent-pid', str(os.getpid())],
                                        stdout=self.output, stderr=subprocess.STDOUT,
                                        creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        try:
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                if self.process.poll() is not None:
                    raise EvoError('owned fixture service exited before readiness; inspect service-output.txt')
                if ready.exists():
                    try:
                        details = read_json(ready)
                        with urlopen(details['origin'] + '/health', timeout=1) as response:
                            health = json.loads(response.read().decode('utf-8'))
                        if health['id'] == details['id'] and health['version'] == details['version']:
                            self.origin = details['origin']
                            break
                    except (OSError, ValueError, KeyError):
                        pass
                time.sleep(.05)
            if not self.origin:
                raise EvoError('owned fixture service did not become ready')
            public = self.public_directory / 'environment.json'
            public.write_text(json.dumps({'origin': self.origin, 'id': details['id'], 'version': details['version']},
                                         ensure_ascii=False), encoding='utf-8')
            for program in ('fixturectl', 'fixturekb'):
                paths = [str(sys.executable), str(script), str(public)]
                executable, driver, environment = [p.replace('%', '%%') for p in paths]
                (self.bin / (program + '.cmd')).write_text(
                    f'@echo off\n"{executable}" -X utf8 "{driver}" client --environment "{environment}" '
                    f'--program {program} -- %*\n', encoding='utf-8')
            data = FixtureData(environment_path(self.binding))
            self.entry.write_text(data.data.get('entry', '').replace('{origin}', self.origin) + '\n', encoding='utf-8')
            (self.directory / 'binding.json').write_text(json.dumps({'origin': self.origin, 'binding': self.binding},
                                                                  ensure_ascii=False, indent=2), encoding='utf-8')
            return self
        except Exception:
            self.close()
            raise

    def close(self) -> None:
        if self.process is None:
            return
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=3)
        stopped = self.process.poll() is not None
        if self.output:
            self.output.close()
            self.output = None
        (self.directory / 'cleanup.json').write_text(json.dumps({'schema': 'agentbase.evidence-fixture-cleanup/v1',
                                                                'owned_process_stopped': stopped,
                                                                'exit_code': self.process.returncode}), encoding='utf-8')


def grade_attempt(item: dict, binding: dict, answer: Path, attempt: Path, trace: dict | None = None) -> dict:
    validate_binding({'mixed_evidence': binding})
    folder = attempt / 'mixed-evidence'
    metadata = read_json(folder / 'binding.json')
    if metadata['binding'] != binding:
        raise EvoError('fixture receipt belongs to another frozen environment')
    requests_path = folder / 'requests.jsonl'
    requests = ([json.loads(line) for line in requests_path.read_text(encoding='utf-8').splitlines()]
                if requests_path.is_file() else None)
    cleanup = read_json(folder / 'cleanup.json')
    if not cleanup.get('owned_process_stopped'):
        raise EvoError('this attempt still owns a running fixture service')
    score = score_answer(item, answer.read_text(encoding='utf-8'), FixtureData(environment_path(binding)),
                         origin=metadata['origin'], requests=requests, trace=trace)
    validate_binding({'mixed_evidence': binding})
    return {'score': score, 'values': {
        'quality.required_found': score['required_found'], 'quality.required_total': score['required_total'],
        'quality.critical_missing': score['critical_missing'], 'quality.passed': score['passed'],
        'quality.reward': score['reward'], 'quality.position_score': score['position_score'],
        'quality.extra_positions': score['extra_positions'], 'quality.invalid_locations': score['invalid_count'],
        'quality.duplicate_positions': score['duplicate_positions'], 'quality.review_required': score['review_required'],
        'quality.handoff_complete': score.get('handoff', {}).get('complete') if score.get('handoff') else None,
    }}
