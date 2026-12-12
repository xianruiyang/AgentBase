"""Deterministic coverage and scope scoring; prose is never a location oracle."""
from __future__ import annotations

import json
import math
from pathlib import Path

from .spec import EvoError

RUBRIC_SCHEMA = 'agentbase.code-location-rubric/v1'
SCORE_SCHEMA = 'agentbase.evo-code-reading-score/v3'
MAX_SOURCE_BYTES = 64 * 1024**2


def rubric_locations(rubric: dict) -> list[dict]:
    return [loc for unit in rubric['units'] for alt in unit['alternatives']
            for kind in ('core', 'context') for loc in alt[kind]]


def validate_rubric(rubric: dict, paths: set[str], root: Path | None = None) -> None:
    from .code_reading_catalog import _location
    if not isinstance(rubric, dict) or set(rubric) != {'schema', 'units'} or rubric['schema'] != RUBRIC_SCHEMA:
        raise EvoError('position_rubric must use ' + RUBRIC_SCHEMA)
    if not isinstance(rubric['units'], list) or not 1 <= len(rubric['units']) <= 100:
        raise EvoError('position_rubric requires 1..100 evidence units')
    ids = set()
    files = SourceLines(root) if root is not None else None
    for unit in rubric['units']:
        if not isinstance(unit, dict) or set(unit) != {'id', 'weight', 'critical', 'alternatives'}:
            raise EvoError('evidence unit requires id, weight, critical, alternatives')
        if not isinstance(unit['id'], str) or not unit['id'] or unit['id'] in ids:
            raise EvoError('evidence unit ids must be nonempty and unique')
        ids.add(unit['id'])
        if type(unit['weight']) not in (int, float) or not math.isfinite(unit['weight']) or not 0 < unit['weight'] <= 1000:
            raise EvoError('evidence weight must be finite and positive, at most 1000')
        if type(unit['critical']) is not bool or not isinstance(unit['alternatives'], list) or not 1 <= len(unit['alternatives']) <= 16:
            raise EvoError('evidence unit requires boolean critical and 1..16 alternatives')
        for alt in unit['alternatives']:
            if not isinstance(alt, dict) or set(alt) != {'core', 'context'}:
                raise EvoError('each alternative requires core and context ranges')
            if any(not isinstance(alt[kind], list) or len(alt[kind]) > 256 for kind in ('core', 'context')) or not alt['core']:
                raise EvoError('each alternative requires nonempty core and bounded context')
            for kind in ('core', 'context'):
                for loc in alt[kind]:
                    parsed = _location(loc, 'position_rubric.' + kind)
                    if 'label' in parsed or parsed['path'] not in paths or Path(parsed['path']).drive:
                        raise EvoError('rubric ranges must reference snapshot files without labels')
                    if files:
                        points, _ = files.points(parsed)
                        if kind == 'core' and not points:
                            raise EvoError('core range contains no nonblank evidence')


class SourceLines:
    def __init__(self, root: Path):
        self.root = root.resolve()
        self.cache: dict[str, tuple[int, set[int]]] = {}

    def file(self, name: str) -> tuple[int, set[int]]:
        path = Path(name)
        if path.is_absolute() or path.drive or '..' in path.parts:
            raise EvoError('unsafe position path')
        resolved = (self.root / path).resolve()
        if not resolved.is_relative_to(self.root) or not resolved.is_file():
            raise EvoError('position file is absent from snapshot')
        if name not in self.cache:
            if resolved.stat().st_size > MAX_SOURCE_BYTES:
                raise EvoError('position source exceeds 64 MiB per-file scoring limit')
            lines = resolved.read_bytes().splitlines()
            self.cache[name] = len(lines), {i for i, line in enumerate(lines, 1) if line.strip()}
        return self.cache[name]

    def points(self, loc: dict) -> tuple[set[tuple[str, int]], bool]:
        from .code_reading_adapter import _answer_location
        parsed = _answer_location(loc)
        name = parsed[0]
        length, nonblank = self.file(name)
        name = name.casefold()
        if len(parsed) == 1:
            return {(name, line) for line in nonblank}, True
        start, end = (parsed[1], parsed[1]) if len(parsed) == 2 else parsed[1:]
        if end > length:
            raise EvoError('position range exceeds frozen file length')
        return {(name, line) for line in nonblank if start <= line <= end}, False


def score_locations(item: dict, answer_text: str, root: Path, answer_format: str) -> dict:
    from .code_reading_adapter import _group_locations, _tree_locations
    rubric = item['position_rubric']
    files = SourceLines(root)
    total = len(rubric['units'])
    base = {'schema': SCORE_SCHEMA, 'required_total': total, 'analysis_score': None,
            'analysis_status': 'optional subjective assessment; excluded from location score'}
    def bad(message):
        return {**base, 'valid': False, 'passed': False, 'format_error': message,
                'required_found': 0, 'critical_missing': sum(u['critical'] for u in rubric['units']), 'extra_count': 0,
                'reported_unique': 0, 'position_score': 0.0, 'reward': 0.0}
    if len(answer_text.encode('utf-8')) > 1024 * 1024:
        return bad('answer exceeds 1 MiB')
    try:
        answer = json.loads(answer_text)
        key = 'locations' if answer_format == 'flat-v1' else 'tree' if answer_format == 'path-tree-v1' else 'files'
        if not isinstance(answer, dict) or set(answer) - {key, 'explanation'} or key not in answer:
            return bad('answer must use the selected locations transport')
        if 'explanation' in answer and not isinstance(answer['explanation'], str):
            return bad('explanation must be a string')
        if not isinstance(answer[key], str if answer_format == 'path-tree-v1' else list):
            return bad('incorrect locations transport type')
        locations = (answer[key] if answer_format == 'flat-v1' else _tree_locations(answer[key])
                     if answer_format == 'path-tree-v1' else _group_locations(answer[key], notes=answer_format == 'file-notes-v1'))
        if not isinstance(locations, list) or len(locations) > 10000:
            return bad('locations must be a bounded array')
    except (EvoError, ValueError, TypeError, KeyError) as exc:
        return bad(str(exc))
    reported, reported_files, duplicate_lines, claimed_lines = set(), set(), 0, 0
    invalid, empty_files = [], set()
    for index, loc in enumerate(locations):
        try:
            points, file_only = files.points(loc)
            name = Path(loc['path']).as_posix().casefold()
            # A path without coordinates proves file discovery, not every line in it.
            if file_only:
                points = {(name, 0)}
            duplicate_lines += len(points & reported)
            if file_only and not points:
                duplicate_lines += int(name in empty_files)
                empty_files.add(name)
            claimed_lines += len(points) or int(file_only)
            reported |= points
            reported_files.add(name)
        except (EvoError, OSError, ValueError, TypeError, KeyError) as exc:
            invalid.append({'index': index, 'reason': str(exc)})
    units, allowed, core_union = [], set(), set()
    weight_total = sum(unit['weight'] for unit in rubric['units'])
    missing_weight, critical_missing = 0.0, 0
    for unit in rubric['units']:
        alternatives = []
        for number, alt in enumerate(unit['alternatives']):
            core, context, file_core = set(), set(), set()
            for loc in alt['core']:
                points, file_only = files.points(loc)
                if file_only:
                    file_core.add(Path(loc['path']).as_posix().casefold())
                    context.add((Path(loc['path']).as_posix().casefold(), 0))
                else:
                    core |= points
                context |= points
            for loc in alt['context']:
                context |= files.points(loc)[0]
            denominator = len(core) + len(file_core)
            if not denominator:
                raise EvoError('rubric core has no scoreable evidence')
            covered = len(core & reported) + len(file_core & reported_files)
            alternatives.append((covered / denominator, len(context & reported), -number,
                                 core, context, file_core, covered, denominator))
        chosen = max(alternatives, key=lambda value: value[:3])
        coverage, _, number, core, context, file_core, covered, denominator = chosen
        allowed |= context
        core_union |= core | {(name, 0) for name in file_core}
        missing_weight += unit['weight'] * (1 - coverage)
        critical_missing += int(unit['critical'] and covered < denominator)
        units.append({'id': unit['id'], 'alternative': -number + 1, 'weight': unit['weight'],
                      'critical': unit['critical'], 'coverage': round(coverage, 6),
                      'covered': covered, 'required': denominator, 'complete': covered == denominator})
    extra = reported - allowed
    coverage = 1 - missing_weight / weight_total
    missing_penalty = 70 * (1 - coverage)
    excess_penalty = 20 * min(1, len(extra) / max(1, len(core_union)))
    invalid_duplicate_penalty = 10 * min(1, len(invalid) / max(1, len(locations)) + duplicate_lines / max(1, claimed_lines))
    score = max(0.0, 100 - missing_penalty - excess_penalty - invalid_duplicate_penalty) if coverage > 0 else 0.0
    found = sum(unit['complete'] for unit in units)
    return {**base, 'valid': True, 'format_error': None, 'passed': found == total and not invalid,
            'required_found': found, 'critical_missing': critical_missing, 'units': units,
            'weighted_coverage': round(coverage, 6), 'extra_count': len(extra), 'extra_lines': len(extra),
            'invalid_count': len(invalid), 'invalid_locations': invalid, 'duplicate_lines': duplicate_lines,
            'reported_unique': len(reported), 'reported_nonblank_lines': sum(line > 0 for _, line in reported),
            'penalties': {'missing': round(missing_penalty, 4), 'excess': round(excess_penalty, 4),
                          'invalid_duplicate': round(invalid_duplicate_penalty, 4)},
            'position_score': round(score, 4), 'reward': round(score / 100, 6)}
