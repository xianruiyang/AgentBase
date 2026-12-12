from __future__ import annotations

import copy
import hashlib
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from evo.cli import main
from evo.code_reading_adapter import grade_attempt, score_answer, subject_prompt
from evo.code_reading_catalog import import_catalog, load_catalog, resolve_catalog
from evo.location_scoring import RUBRIC_SCHEMA, validate_rubric
from evo.spec import EvoError


def loc(start=None, end=None, path='a.py'):
    return {'path': path, **({} if start is None else {'line': start} if end is None else
                            {'start_line': start, 'end_line': end})}


class LocationScoringTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.snapshots = self.root / 'snapshots'
        self.workspace = self.snapshots / 'sample'
        self.workspace.mkdir(parents=True)
        # Core is lines 2,4,8. Blank lines and nearby context are not extra evidence.
        (self.workspace / 'a.py').write_text('context\ndef f():\n\n    pass\ncontext\nx\nx\ncall()\nx\nx\n', encoding='utf-8')
        (self.workspace / 'other.py').write_text('different\n', encoding='utf-8')
        self.item = {'id': 'locate', 'family': 'synthetic', 'workspace': 'sample',
                     'prompt': 'Locate f and its call.', 'answer_max_lines': 4,
                     'position_rubric': {'schema': RUBRIC_SCHEMA, 'units': [
                         {'id': 'definition', 'weight': 2, 'critical': True,
                          'alternatives': [{'core': [loc(2, 4)], 'context': [loc(1, 5)]}]},
                         {'id': 'call', 'weight': 1, 'critical': False,
                          'alternatives': [{'core': [loc(8)], 'context': []}]},
                     ]}}

    def score(self, locations, explanation=''):
        return score_answer(self.item, json.dumps({'locations': locations, 'explanation': explanation}),
                            snapshot_root=self.workspace)

    def catalog(self):
        source = self.root / 'questions.json'
        source.write_text(json.dumps({'schema': 'agentbase.code-reading-source/v2', 'id': 'synthetic',
            'version': '2', 'items': [self.item], 'groups': [{'id': 'all', 'items': ['locate']}]}), encoding='utf-8')
        catalog = self.root / 'catalog.json'
        output = StringIO()
        with redirect_stdout(output):
            self.assertEqual(main(['code-reading-import', '--source', str(source), '--snapshot-root',
                                   str(self.snapshots), '--output', str(catalog)]), 0)
        self.assertEqual(json.loads(output.getvalue())['evidence_units'], 2)
        return catalog, load_catalog(catalog)

    def test_union_coverage_context_and_blank_lines(self):
        exact = self.score([loc(2), loc(4), loc(8)])
        self.assertEqual(exact['position_score'], 100)
        self.assertTrue(exact['passed'])
        self.assertEqual(exact['reported_nonblank_lines'], 3)
        self.assertEqual(self.score([loc(1, 5), loc(8)])['position_score'], 100)

    def test_missing_is_more_costly_than_extra_and_critical_is_separate(self):
        missing = self.score([loc(8)])
        broad = self.score([loc(1, 10)])
        self.assertGreater(missing['penalties']['missing'], broad['penalties']['excess'])
        self.assertEqual(missing['critical_missing'], 1)
        self.assertFalse(missing['passed'])
        self.assertTrue(broad['passed'])
        self.assertEqual(broad['extra_lines'], 4)
        self.assertLess(broad['position_score'], 100)

    def test_file_only_does_not_claim_all_source_lines(self):
        self.assertEqual(self.score([loc()])['position_score'], 0)
        self.item['position_rubric']['units'] = [{'id': 'file', 'weight': 1, 'critical': True,
            'alternatives': [{'core': [loc()], 'context': []}]}]
        self.assertEqual(self.score([loc()])['position_score'], 100)
        self.assertEqual(self.score([loc(2, 4)])['position_score'], 100)

    def test_navigation_range_allows_outer_closure_but_requires_body_and_inner_structure(self):
        (self.workspace / 'choice.cpp').write_text(
            '// navigation context\nint choose(bool enabled) {\n    if (enabled) {\n'
            '        return 1;\n    }\n    return 0;\n}\n\n'
            'int unrelated() {\n    return 2;\n}\n', encoding='utf-8')
        self.item['position_rubric']['units'] = [{
            'id': 'definition', 'weight': 1, 'critical': True,
            'alternatives': [{'core': [loc(2, 6, 'choice.cpp')],
                              'context': [loc(1, 7, 'choice.cpp')]}],
        }]
        for start, end in ((2, 6), (2, 7), (1, 7)):
            result = self.score([loc(start, end, 'choice.cpp')])
            self.assertTrue(result['passed'])
            self.assertEqual(result['position_score'], 100)
        self.assertFalse(self.score([loc(2, 5, 'choice.cpp')])['passed'])
        self.assertFalse(self.score([loc(2, 4, 'choice.cpp'), loc(6, path='choice.cpp')])['passed'])
        expanded = self.score([loc(2, 11, 'choice.cpp')])
        self.assertTrue(expanded['passed'])
        self.assertEqual(expanded['extra_lines'], 3)
        self.assertLess(expanded['position_score'], 100)

    def test_invalid_duplicate_and_unrelated_positions(self):
        for wrong in (loc(99), loc(path='../escape'), loc(path='missing.py'), loc(0)):
            result = self.score([loc(2, 4), loc(8), wrong])
            self.assertEqual(result['invalid_count'], 1)
            self.assertFalse(result['passed'])
        duplicate = self.score([loc(2, 4), loc(4), loc(8)])
        self.assertEqual(duplicate['duplicate_lines'], 1)
        self.assertLess(duplicate['position_score'], 100)
        self.assertEqual(self.score([loc(1, path='other.py')])['position_score'], 0)
        self.assertEqual(self.score([])['position_score'], 0)

    def test_alternative_definition_is_not_missing_or_extra(self):
        self.item['position_rubric']['units'][0]['alternatives'].append(
            {'core': [loc(1, path='other.py')], 'context': []})
        result = self.score([loc(1, path='other.py'), loc(8)])
        self.assertEqual(result['position_score'], 100)
        self.assertEqual(result['units'][0]['alternative'], 2)

    def test_prose_cannot_change_position_score(self):
        positions = [loc(2, 4), loc(8)]
        self.assertEqual(self.score(positions), self.score(positions, 'A deliberately false algorithm explanation.'))
        self.assertIsNone(self.score(positions)['analysis_score'])
        self.assertEqual(self.score([], 'All the correct conceptual analysis')['position_score'], 0)

    def test_transports_share_range_scoring(self):
        answers = {
            'flat-v1': {'locations': [loc(2, 4), loc(8)]},
            'file-groups-v1': {'files': [{'path': 'a.py', 'at': ['2-4', '8']}]},
            'file-notes-v1': {'files': [{'path': 'a.py', 'entries': [{'at': '2-4', 'note': ''}, {'at': '8', 'note': ''}]}]},
            'path-tree-v1': {'tree': 'a.py  2-4,8'},
        }
        for answer_format, answer in answers.items():
            with self.subTest(answer_format=answer_format):
                result = score_answer(self.item, json.dumps(answer), answer_format=answer_format, snapshot_root=self.workspace)
                self.assertEqual(result['position_score'], 100)
                key = next(iter(answer))
                malformed = score_answer(self.item, json.dumps({key: 7}), answer_format=answer_format, snapshot_root=self.workspace)
                self.assertFalse(malformed['valid'])
                self.assertEqual(malformed['critical_missing'], 1)

    def test_rubric_rejects_bad_oracles_before_evaluation(self):
        for core in ([loc(99)], [loc(3)], [loc(path='absent')]):
            rubric = copy.deepcopy(self.item['position_rubric'])
            rubric['units'][0]['alternatives'][0]['core'] = core
            with self.assertRaises(EvoError):
                validate_rubric(rubric, {'a.py', 'other.py'}, self.workspace)

    def test_catalog_runtime_and_offline_cli_without_oracle_leak(self):
        catalog, data = self.catalog()
        self.assertEqual(data['schema'], 'agentbase-evo-code-reading-catalog/v2')
        spec = {'evaluations': {'catalog': {'source': catalog.name,
                    'sha256': hashlib.sha256(catalog.read_bytes()).hexdigest()}},
                'runtime': {'code_reading': {'snapshot_root': str(self.snapshots)}}}
        item = resolve_catalog(spec, self.root / 'research.json')['evaluations']['items'][0]
        self.assertEqual(item['protocol'], 'code-reading-locations/v2')
        binding = item['runtime']['code_reading']
        for fmt in ('flat-v1', 'file-groups-v1', 'file-notes-v1', 'path-tree-v1'):
            prompt = subject_prompt(item, {**binding, 'answer_format': fmt})
            self.assertNotIn('position_rubric', prompt)
            self.assertNotIn('"core"', prompt)
            self.assertNotIn('"weight"', prompt)
            self.assertNotIn('necessary semantics', prompt)
            self.assertIn('No algorithm explanation or behavioral analysis is required', prompt)
        answer = self.root / 'answer.json'
        answer.write_text(json.dumps({'locations': [loc(2, 4), loc(8)]}), encoding='utf-8')
        output = StringIO()
        command = ['code-reading-score', '--catalog', str(catalog), '--snapshot-root', str(self.snapshots),
                   '--item', 'locate', '--answer', str(answer)]
        with redirect_stdout(output):
            self.assertEqual(main(command), 0)
        result = json.loads(output.getvalue())
        self.assertEqual(result['position_score'], 100)
        self.assertFalse(result['model_invoked'])
        with redirect_stderr(StringIO()):
            self.assertEqual(main(command + ['--output', str(answer)]), 2)
        (self.workspace / 'a.py').write_text('changed\n', encoding='utf-8')
        with self.assertRaisesRegex(EvoError, 'differs'):
            grade_attempt(item, binding, answer)


if __name__ == '__main__':
    unittest.main()
