from __future__ import annotations

import contextlib
import io
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from evo.cli import main
from evo.repeat import prepare_repeat
from evo.runtime import run
from evo.spec import EvoError
from evo.summary import _align_trace, _model_groups, _trace_summary, summarize
from evo.view import render_model
from test_evo_runtime import RuntimeFixture, make_spec


class ResearchTests(unittest.TestCase):
    def test_preview_then_enqueue_one_sample_is_idempotent(self):
        fixture = RuntimeFixture(self)
        study = fixture.submit(make_spec(item_count=2))
        source = fixture.store.jobs(study)[0]
        frozen = fixture.store.study(study)['spec']
        with patch('evo.runtime.run', side_effect=AssertionError('must not run')):
            preview = prepare_repeat(fixture.store, study, source['id'], 2)
            self.assertFalse(preview['queued'])
            self.assertEqual(len(fixture.store.jobs()), 2)
            queued = prepare_repeat(fixture.store, study, source['id'], 2, enqueue=True)
            repeated = prepare_repeat(fixture.store, study, source['id'], 2, enqueue=True)
        self.assertEqual(queued['study'], repeated['study'])
        self.assertTrue(repeated['existing_sample'])
        self.assertEqual(len(fixture.store.jobs()), 3)
        child = fixture.store.jobs(int(queued['study'][1:]))[0]
        self.assertEqual(child['plan']['replicate'], 2)
        self.assertEqual(child['plan']['runtime'], source['plan']['runtime'])
        self.assertEqual(child['plan']['source_inventory'], source['plan']['source_inventory'])
        self.assertEqual(fixture.store.study(study)['spec'], frozen)
        self.assertNotEqual(child['identity'], source['identity'])
        self.assertNotRegex(render_model(preview), r'\b[0-9a-f]{64}\b')

    def test_changed_source_or_recipe_does_not_enqueue(self):
        fixture = RuntimeFixture(self)
        spec = make_spec()
        asset = fixture.project / 'rule.txt'
        asset.write_text('original', encoding='utf-8')
        spec['components']['agents_md'] = [{'id': 'rule', 'source': 'rule.txt'}]
        spec['combinations'][0]['members'] = {'agents_md': ['rule']}
        study = fixture.submit(spec)
        job = fixture.store.jobs(study)[0]['id']
        asset.write_text('changed', encoding='utf-8')
        with self.assertRaisesRegex(EvoError, 'sources changed: agents_md:rule'):
            prepare_repeat(fixture.store, study, job, 2, enqueue=True)
        asset.write_text('original', encoding='utf-8')
        with patch('evo.runtime.execution_recipe', return_value={}):
            with self.assertRaisesRegex(EvoError, 'recipe changed'):
                prepare_repeat(fixture.store, study, job, 2, enqueue=True)
        self.assertEqual(len(fixture.store.jobs()), 1)

    def test_bad_selection_does_not_enqueue(self):
        fixture = RuntimeFixture(self)
        study = fixture.submit(make_spec())
        job = fixture.store.jobs(study)[0]['id']
        for selected, replicate in ((job + 1, 2), (job, 1), (job, 0), (job, 101)):
            with self.assertRaises(EvoError):
                prepare_repeat(fixture.store, study, selected, replicate, enqueue=True)
        self.assertEqual(len(fixture.store.jobs()), 1)

    def test_cli_and_summary_consume_receipts_without_rerunning(self):
        fixture = RuntimeFixture(self)
        study = fixture.submit(make_spec())
        job = fixture.store.jobs(study)[0]['id']
        run(fixture.store, study=study)
        path = fixture.state / 'jobs' / f'j{job}' / 'receipt.json'
        original = path.read_bytes()
        with patch('evo.runtime.run', side_effect=AssertionError('must not run')):
            result = summarize(fixture.store, study)
            with contextlib.redirect_stdout(io.StringIO()) as output:
                code = main(['prepare-repeat', '--state-root', str(fixture.state), '--study', f's{study}',
                             '--job', f'j{job}', '--replicate', '2'])
        self.assertEqual(code, 0)
        self.assertIn('"model_invoked":false', output.getvalue())
        self.assertEqual(result['jobs'][0]['quality']['quality.reward'], 1)
        self.assertGreater(result['jobs'][0]['subject_seconds'], 0)
        self.assertIsNone(result['jobs'][0]['trace']['tool_calls'])
        self.assertEqual(path.read_bytes(), original)
        self.assertIn('"operation":"summary"', render_model(result))

    def test_failures_before_process_creation_and_missing_trace_are_distinct(self):
        trace = {'observed': [{'coverage': {'complete_scan': True}, 'events': [
            {'kind': 'tool_call', 'output_status': 'failed', 'line': 3, 'end_line': 4},
            {'kind': 'tool_call', 'output_status': 'completed', 'line': 5},
            {'kind': 'command', 'exit_code': 0, 'line': 6}]}]}
        result = _trace_summary(trace)
        self.assertEqual(result['commands'], 1)
        self.assertEqual(result['failed_commands_observed'], 0)
        self.assertEqual(result['failed_tool_calls_observed'], 1)
        self.assertEqual(result['failures'][0]['line'], 3)
        self.assertIsNone(_trace_summary({})['commands'])

    def test_missing_first_agent_trace_does_not_relabel_second_agent(self):
        child = {'identity': {'thread_id': 'child'}, 'events': [
            {'kind': 'tool_call', 'output_status': 'failed', 'line': 8}], 'coverage': {'complete_scan': True}}
        trace = _align_trace({'observed': [child]}, [{'thread_id': 'root'}, {'thread_id': 'child'}])
        result = _trace_summary(trace)
        self.assertFalse(result['complete_scan'])
        self.assertEqual(result['failures'][0]['agent'], 'a2')

    def test_model_grouping_preserves_unknown_and_avoids_token_double_count(self):
        groups = _model_groups([{'pricing_groups': [
            {'model': 'model-a', 'usage': {'input_tokens': 100, 'cached_input_tokens': 80,
                                          'output_tokens': 10, 'total_tokens': 110},
             'request_count': 1, 'cost_usd': None},
            {'model': 'model-a', 'usage': {'input_tokens': 50, 'cached_input_tokens': 40,
                                          'output_tokens': 5, 'total_tokens': 55},
             'request_count': 1, 'cost_usd': 0.1}]}])
        self.assertEqual(groups[0]['usage']['total_tokens'], 165)
        self.assertEqual(groups[0]['usage']['cached_input_tokens'], 120)
        self.assertIsNone(groups[0]['api_equivalent_usd'])
        self.assertIsNone(groups[0]['usage']['reasoning_output_tokens'])
        priced = _model_groups([{'pricing_groups': [
            {'model': 'model-a', 'usage': {}, 'request_count': 1, 'cost_usd': '0.000000001'},
            {'model': 'model-a', 'usage': {}, 'request_count': 1, 'cost_usd': '0.000000002'}]}])
        from decimal import Decimal
        self.assertEqual(Decimal(priced[0]['api_equivalent_usd']), Decimal('0.000000003'))

    def test_model_view_hides_machine_hash_inside_error(self):
        value = {'schema': 'agentbase-evo-summary/v1', 'study': 's1', 'job_count': 1,
                 'jobs': [{'job': 'j1', 'error': 'mismatch ' + 'a' * 64}],
                 'summary_seconds': 0, 'accounting': 'unknown remains unknown'}
        self.assertNotIn('a' * 64, render_model(value))
        self.assertIn('a' * 64, json.dumps(value))
        self.assertIn('"job_count":0', render_model({**value, 'jobs': [], 'job_count': 0}))
