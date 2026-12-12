from __future__ import annotations

import copy
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError
from urllib.request import Request, urlopen

EVALUATION_ROOT = Path(__file__).resolve().parents[1]
if str(EVALUATION_ROOT) not in sys.path:
    sys.path.insert(0, str(EVALUATION_ROOT))

from evo.cli import main
from evo.mixed_evidence_adapter import FixtureSession, grade_attempt, subject_prompt, validate_binding
from evo.mixed_evidence_catalog import import_catalog, validate_catalog
from evo.mixed_evidence_fixture import FixtureData, FixtureError
from evo.mixed_evidence_scoring import score_answer, score_handoff
from evo.runtime import artifacts, recover, run, submit
from evo.spec import EvoError, load_spec
from evo.store import Store


class EvoMixedEvidenceTests(unittest.TestCase):
    """Synthetic transport/lifecycle tests, not the local research questions."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        self.project = self.root / 'project'
        self.assets = self.project / 'local' / 'assets'
        self.environment = self.assets / 'sample'
        public = self.environment / 'public'
        public.mkdir(parents=True)
        (public / 'data.txt').write_text('unrelated\nvalue=1\nvalue=2\nmore\n', encoding='utf-8')
        manifest = {
            'schema': 'agentbase.evidence-fixture/v1', 'id': 'synthetic', 'version': '2',
            'cli': {'help': 'fixturectl status <alias> --json',
                    'sections': {'status': 'fixturectl status <alias> --json', 'version': '2'}},
            'routes': {'/api/status/sample': {'body': {'value': 2, 'noise': 3}},
                       '/web/current': {'body': '<h2 id="value">value</h2>', 'content_type': 'text/html',
                                        'title': 'Value reader', 'version': '2', 'sections': {'value': 'value=2'}},
                       '/api/unavailable': {'status': 503, 'body': {'error': 'unavailable'}}},
            'kb': [{'id': 'value-v2', 'title': 'Value reader', 'version': '2', 'sections': {'value': 'value=2'}},
                   *[{'id': f'old-{i}', 'title': 'Value reader', 'version': '1', 'sections': {'value': 'value=1'}}
                     for i in range(15)]],
            'entry': 'CLI: fixturectl --help\nService: {origin}\nKB: fixturekb search "Value" --version 2',
        }
        (self.environment / 'fixture.json').write_text(json.dumps(manifest), encoding='utf-8')
        self.item = {'id': 'sample', 'family': 'synthetic', 'environment': 'sample', 'prompt': 'Locate value.',
                     'rubric': {'units': [{'id': 'value', 'alternatives': [
                         {'kind': 'file', 'source': 'data.txt', 'locator': '2-3'}]}]}}
        self.source = self.project / 'questions.json'
        self.source.write_text(json.dumps({
            'schema': 'agentbase.mixed-evidence-source/v1', 'id': 'synthetic', 'version': '1',
            'items': [self.item], 'groups': [{'id': 'all', 'items': ['sample']}],
        }), encoding='utf-8')
        self.catalog = import_catalog(self.source, self.assets, self.project)
        self.binding = {'asset_root': str(self.assets), 'environment': 'sample',
                        'snapshot': self.catalog['environments']['sample']}
        self.data = FixtureData(self.environment)

    @staticmethod
    def answer(kind='file', source='data.txt', locator='2-3', note=''):
        return json.dumps({'evidence': [{'kind': kind, 'source': source, 'locator': locator, 'note': note}],
                           'unconfirmed': [], 'note': ''})

    def test_catalog_separates_tasks_and_freezes_project_assets(self):
        validate_catalog(self.catalog)
        self.assertEqual(validate_binding({'mixed_evidence': self.binding}, self.project), self.binding)
        with self.assertRaises(EvoError):
            validate_binding({'mixed_evidence': self.binding}, self.root / 'other')
        changed = copy.deepcopy(self.catalog)
        changed['items'][0]['model'] = 'not-a-task-field'
        with self.assertRaises(EvoError):
            validate_catalog(changed)
        (self.environment / 'public' / 'data.txt').write_text('changed', encoding='utf-8')
        with self.assertRaises(EvoError):
            validate_binding({'mixed_evidence': self.binding})

    def test_positions_penalize_missing_extra_invalid_and_duplicate(self):
        full = score_answer(self.item, self.answer(), self.data, requests=[])
        missing = score_answer(self.item, self.answer(locator='2'), self.data, requests=[])
        wide = score_answer(self.item, self.answer(locator='1-4'), self.data, requests=[])
        invalid = score_answer(self.item, self.answer(locator='2-9'), self.data, requests=[])
        repeated = json.loads(self.answer()); repeated['evidence'] *= 2
        duplicate = score_answer(self.item, json.dumps(repeated), self.data, requests=[])
        self.assertTrue(full['passed'])
        self.assertEqual(full['position_score'], 100)
        self.assertLess(missing['position_score'], wide['position_score'])
        self.assertEqual(wide['extra_positions'], 2)
        self.assertEqual(invalid['invalid_count'], 1)
        self.assertEqual(duplicate['duplicate_positions'], 2)
        self.assertFalse(full['review_required'])
        self.assertTrue(score_answer(self.item, self.answer(note='navigation'), self.data, requests=[])['review_required'])

    def test_read_unknown_is_not_known_failure_and_writes_fail(self):
        item = copy.deepcopy(self.item)
        item['rubric']['observations'] = [{'path': '/api/status/sample', 'minimum': 1}]
        unknown = score_answer(item, self.answer(), self.data)
        missing = score_answer(item, self.answer(), self.data, requests=[])
        writes = score_answer(item, self.answer(), self.data,
                              requests=[{'method': 'GET', 'path': '/api/status/sample'},
                                        {'method': 'POST', 'path': '/api/status/sample'}])
        self.assertIsNone(unknown['reward'])
        self.assertFalse(unknown['behavior_observed'])
        self.assertEqual(missing['reward'], 0)
        self.assertTrue(missing['behavior_observed'])
        self.assertEqual(writes['reward'], 0)
        self.assertEqual(writes['write_attempts'], 1)

    def test_readers_and_fts_version_filter_use_same_frozen_sources(self):
        from evo.mixed_evidence_fixture import select_fields
        self.assertEqual(select_fields({'loaded.revision': 'r2'}, '$.loaded.revision'), {'loaded.revision': 'r2'})
        command = self.data.read('command', 'fixturectl status sample --fields value --json', 'value')
        url = self.data.read('url', '/api/status/sample', 'value')
        self.assertEqual(command, url)
        self.assertEqual(self.data.read('url', '/api/status/sample', '$.value'), url)
        self.assertEqual(self.data.read('command', 'fixturectl help status', 'status')['positions'], {'status'})
        self.assertEqual(self.data.read('command', 'fixturectl --help', '[status]')['positions'], {'status'})
        self.assertEqual(self.data.read('url', '/web/current#value', '')['positions'], {'value'})
        self.assertEqual(self.data.read('kb', 'value-v2', 'value')['positions'], {'value'})
        self.assertEqual(self.data.read('kb', 'value-v2', 'sections.value')['positions'], {'value'})
        result = self.data.http('/kb/search?q=Value&version=2')[2]
        self.assertEqual([r['id'] for r in result['results']], ['value-v2'])
        with self.assertRaises(FixtureError):
            self.data.read('command', 'fixturectl delete sample', '')
        with self.assertRaises(FixtureError):
            self.data.read('url', 'http://example.invalid/api/status/sample', 'value')

    def test_bounded_limitation_is_scored_without_invented_analysis(self):
        item = copy.deepcopy(self.item)
        item['rubric']['units'] = [{'id': 'gap', 'unconfirmed': {'source': '/api/unavailable', 'status': 'unavailable'}}]
        answer = json.dumps({'evidence': [], 'unconfirmed': [
            {'source': '/api/unavailable', 'status': 'unavailable', 'note': ''}], 'note': ''})
        self.assertTrue(score_answer(item, answer, self.data, requests=[])['passed'])
        self.assertEqual(score_answer(item, self.answer(), self.data, requests=[])['critical_missing'], 1)

    def test_owned_loopback_cli_is_readonly_and_cleanup_is_recorded(self):
        session = FixtureSession(self.binding, self.root / 'workspace', self.root / 'attempt').start()
        self.addCleanup(session.close)
        cli = subprocess.run([str(session.bin / 'fixturectl.cmd'), 'status', 'sample', '--fields', 'value', '--json'],
                             capture_output=True, text=True, encoding='utf-8', timeout=10)
        self.assertEqual(cli.returncode, 0, cli.stderr)
        self.assertEqual(json.loads(cli.stdout), {'value': 2})
        with urlopen(session.origin + '/kb/search?q=Value&version=2') as response:
            self.assertEqual(json.load(response)['results'][0]['id'], 'value-v2')
        with self.assertRaises(HTTPError) as raised:
            urlopen(Request(session.origin + '/api/status/sample', data=b'{}', method='POST'))
        self.assertEqual(raised.exception.code, 405)
        raised.exception.close()
        session.close()
        self.assertIsNotNone(session.process.poll())
        self.assertTrue(json.loads((session.directory / 'cleanup.json').read_text())['owned_process_stopped'])
        events = [json.loads(line) for line in (session.directory / 'requests.jsonl').read_text().splitlines()]
        self.assertTrue(any(e['method'] == 'POST' for e in events))

    def test_native_handoff_joins_lineage_timestamps_and_same_child(self):
        trace = {'observed': [
            {'identity': {'thread_id': 'root'}, 'events': [
                {'kind': 'spawn_agent', 'role': 'evidence', 'outcome': 'created', 'name': 'lookup', 'child_thread_id': 'child'},
                {'kind': 'followup_task', 'outcome': 'created', 'target': 'lookup', 'time': '2026-01-01T00:00:02Z'},
                {'kind': 'progress', 'phase': 'final', 'time': '2026-01-01T00:00:04Z'}]},
            {'identity': {'thread_id': 'child', 'parent_thread_id': 'root'}, 'events': [
                {'kind': 'progress', 'phase': 'final', 'time': '2026-01-01T00:00:01Z'},
                {'kind': 'progress', 'phase': 'final_answer', 'time': '2026-01-01T00:00:03Z'}]},
        ], 'missing': []}
        self.assertTrue(score_handoff(trace)['complete'])
        trace['observed'][0]['events'][1].pop('outcome')
        self.assertTrue(score_handoff(trace)['complete'])
        trace['observed'][0]['events'][1]['outcome'] = 'failed'
        self.assertFalse(score_handoff(trace)['complete'])
        trace['observed'][0]['events'][1].pop('outcome')
        trace['observed'][0]['events'][1]['target'] = 'other'
        self.assertFalse(score_handoff(trace)['complete'])
        self.assertIsNone(score_handoff(None)['complete'])

    def _spec(self):
        catalog = self.project / 'catalog.json'
        catalog.write_text(json.dumps(self.catalog), encoding='utf-8')
        spec = {'schema': 'agentbase-evo-research/v1', 'id': 'synthetic-mixed', 'version': '1',
                'components': {k: [] for k in ('agents_md', 'skills', 'hooks', 'mcp', 'tools', 'agents', 'codex_settings')},
                'combinations': [{'id': 'empty', 'members': {}}],
                'runtime': {'adapter': 'codex', 'model': 'synthetic', 'reasoning_effort': 'low', 'max_agents': 1,
                            'token_reservation': 100, 'mixed_evidence': {'asset_root': str(self.assets)}},
                'evaluations': {'catalog': {'source': str(catalog), 'sha256': hashlib.sha256(catalog.read_bytes()).hexdigest()},
                                'observations': ['quality.passed', 'quality.reward']},
                'fields': [{'id': 'quality.passed', 'type': 'boolean', 'unit': 'flag', 'grain': 'attempt', 'source': 'mixed grader'},
                           {'id': 'quality.reward', 'type': 'number', 'unit': 'ratio', 'grain': 'attempt', 'source': 'mixed grader'}],
                'scoring': [{'id': 'quality', 'version': '1', 'metrics': [
                    {'id': 'reward', 'unit': 'ratio', 'expression': {'aggregate': 'mean', 'field': 'quality.reward'}}]}],
                'selection': {'combinations': ['empty'], 'groups': ['all'], 'replicates': 1},
                'budget': {'concurrency': 1, 'max_tokens': 1000}}
        path = self.project / 'research.json'; path.write_text(json.dumps(spec), encoding='utf-8')
        return path

    def test_queue_runs_fixture_grades_and_recovers_without_second_model(self):
        spec_path = self._spec()
        self.assertEqual(load_spec(spec_path)['evaluations']['items'][0]['protocol'], 'mixed-evidence/v1')
        store = Store(self.root / 'state')
        store.initialize(concurrency=1, model_capacity=1, max_disk_mb=64, min_free_mb=1)
        study = submit(store, spec_path, self.project, self.root / 'work')
        codex = self.root / 'installed'; codex.mkdir()

        def transport(**kwargs):
            item = kwargs['spec']['evaluations']['items'][0]
            self.assertIn('Locate value.', item['prompt'])
            self.assertIn('fixturectl', (kwargs['workspace'] / '.agentbase/mixed-evidence/entry.md').read_text())
            self.assertTrue(kwargs['task_runtime_bin'].is_dir())
            logs = kwargs['attempt_root'] / 'codex-logs'; logs.mkdir()
            (logs / 'last-message.txt').write_text(self.answer(), encoding='utf-8')
            raw = {'schema': 'agentbase.evo-codex-run/v1', 'status': 'completed', 'model_invoked': True,
                   'duration_seconds': .1, 'usage': {'total_tokens': 7}, 'usage_complete': True}
            (kwargs['attempt_root'] / 'codex-result.json').write_text(json.dumps(raw), encoding='utf-8')
            return {'status': 'completed', 'model_invoked': True, 'raw_receipt': raw, 'trace': {}, 'projection': {}}

        with mock.patch.dict(os.environ, {'AGENT_EVALUATION_DISABLE_MODEL': '0', 'AGENTBASE_AGENT_EVALUATOR_DISABLED': '0'}), \
                mock.patch('evo.codex_adapter.run_codex_job', side_effect=transport) as runner:
            status = run(store, study=study, installed_codex_root=codex)
        self.assertEqual(runner.call_count, 1)
        self.assertEqual(status['counts'], {'completed': 1})
        facts = artifacts(store, study)
        self.assertTrue(facts['rows'][0]['values']['quality.passed'])
        self.assertEqual(facts['rows'][0]['values']['quality.reward'], 1)
        job = store.jobs(study)[0]
        attempt = store.root / 'jobs' / f'j{job["id"]}'
        self.assertTrue((attempt / 'mixed-evidence' / 'cleanup.json').is_file())
        # Recovery only re-grades the already completed result and owned-service receipt.
        self.assertTrue(grade_attempt(self.item, self.binding, attempt / 'codex-logs/last-message.txt', attempt)['score']['passed'])

    def test_oracle_runs_without_model_or_native_handoff_fabrication(self):
        self._spec()
        with mock.patch('evo.codex_adapter.run_codex_job', side_effect=AssertionError('model invoked')):
            self.assertEqual(main(['mixed-evidence-oracle', '--catalog', str(self.project / 'catalog.json'),
                                   '--asset-root', str(self.assets), '--item', 'sample',
                                   '--work-root', str(self.root / 'oracle-work')]), 0)
        with self.assertRaises(EvoError):
            subject_prompt(self.item, {'asset_root': str(self.assets), 'environment': '../elsewhere'}, self.root / 'entry')

    def test_completed_raw_recovery_reuses_fixture_receipts_without_launch(self):
        spec_path = self._spec()
        store = Store(self.root / 'state')
        store.initialize(concurrency=1, model_capacity=1, max_disk_mb=64, min_free_mb=1)
        study = submit(store, spec_path, self.project, self.root / 'work')
        job = store.claim(study)
        store.phase(job['id'], 'running')
        attempt = store.root / 'jobs' / f'j{job["id"]}'
        session = FixtureSession(self.binding, self.root / 'recovery-workspace', attempt).start()
        session.close()
        logs = attempt / 'codex-logs'; logs.mkdir()
        (logs / 'last-message.txt').write_text(self.answer(), encoding='utf-8')
        raw = {'schema': 'agentbase.evo-codex-run/v1', 'status': 'completed', 'model_invoked': True,
               'duration_seconds': .1, 'usage': {'total_tokens': 9}, 'usage_complete': True}
        (attempt / 'codex-result.json').write_text(json.dumps(raw), encoding='utf-8')
        with mock.patch('evo.codex_adapter.run_codex_job', side_effect=AssertionError('model rerun')) as launch, \
                mock.patch('evo.mixed_evidence_adapter.FixtureSession.start', side_effect=AssertionError('service rerun')):
            result = recover(store, study)
        launch.assert_not_called()
        self.assertEqual(result['counts'], {'completed': 1})
        self.assertEqual(store.jobs(study)[0]['usage'], 9)
        self.assertTrue(artifacts(store, study)['rows'][0]['values']['quality.passed'])

    def test_launch_failure_still_closes_owned_fixture(self):
        spec_path = self._spec()
        store = Store(self.root / 'state')
        store.initialize(concurrency=1, model_capacity=1, max_disk_mb=64, min_free_mb=1)
        study = submit(store, spec_path, self.project, self.root / 'work')
        codex = self.root / 'installed'; codex.mkdir()
        error = RuntimeError('synthetic launch failed'); error.model_invoked = False
        with mock.patch.dict(os.environ, {'AGENT_EVALUATION_DISABLE_MODEL': '0', 'AGENTBASE_AGENT_EVALUATOR_DISABLED': '0'}), \
                mock.patch('evo.codex_adapter.run_codex_job', side_effect=error):
            run(store, study=study, installed_codex_root=codex)
        job = store.jobs(study)[0]
        cleanup = store.root / 'jobs' / f'j{job["id"]}' / 'mixed-evidence/cleanup.json'
        self.assertTrue(json.loads(cleanup.read_text())['owned_process_stopped'])

    def test_model_disabled_does_not_start_fixture_or_subject(self):
        spec_path = self._spec()
        store = Store(self.root / 'state')
        store.initialize(concurrency=1, model_capacity=1, max_disk_mb=64, min_free_mb=1)
        study = submit(store, spec_path, self.project, self.root / 'work')
        with mock.patch.dict(os.environ, {'AGENT_EVALUATION_DISABLE_MODEL': '1', 'AGENTBASE_AGENT_EVALUATOR_DISABLED': '1'}), \
                mock.patch('evo.codex_adapter.run_codex_job', side_effect=AssertionError('model launch')) as launch, \
                mock.patch('evo.mixed_evidence_adapter.FixtureSession.start', side_effect=AssertionError('fixture launch')) as fixture:
            with self.assertRaises(EvoError):
                run(store, study=study, installed_codex_root=self.root / 'installed')
        launch.assert_not_called(); fixture.assert_not_called()


if __name__ == '__main__':
    unittest.main()
