"""Deterministic source/range/query scoring; navigation prose stays a review field."""
from __future__ import annotations

import json
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import urlsplit

from .mixed_evidence_fixture import FixtureData, FixtureError


def _time(value):
    try:
        parsed = datetime.fromisoformat(value.replace('Z', '+00:00'))
        return parsed.replace(tzinfo=timezone.utc) if parsed.tzinfo is None else parsed.astimezone(timezone.utc)
    except (AttributeError, ValueError):
        return None


def score_handoff(trace: dict | None) -> dict:
    """Join actual native child events; absent evidence remains unknown."""
    result = {'complete': None, 'same_child_followup': None, 'child_finals': None,
              'parent_after_child': None, 'ordinary_messages': None, 'reason': 'public trace unavailable'}
    if not trace or not trace.get('observed'):
        return result
    audits = trace['observed']
    roots = [a for a in audits if not a.get('identity', {}).get('parent_thread_id')]
    if len(roots) != 1:
        return {**result, 'reason': 'native root identity is missing or ambiguous'}
    root = roots[0]
    root_id = root['identity'].get('thread_id')
    spawns = [e for e in root.get('events', []) if e.get('kind') == 'spawn_agent' and e.get('outcome') == 'created'
              and e.get('role') == 'evidence' and e.get('child_thread_id')]
    if len(spawns) != 1:
        return {**result, 'complete': False if not trace.get('missing') else None,
                'reason': 'expected one observable evidence child'}
    spawn = spawns[0]
    children = [a for a in audits if a.get('identity', {}).get('thread_id') == spawn['child_thread_id']
                and a.get('identity', {}).get('parent_thread_id') == root_id]
    if len(children) != 1:
        return {**result, 'reason': 'child lineage or child trace unavailable'}
    child = children[0]
    finals = [_time(e.get('time')) for e in child.get('events', [])
              if e.get('kind') == 'progress' and e.get('phase') in ('final', 'final_answer')]
    finals = sorted(t for t in finals if t)
    targets = {spawn.get('name'), spawn.get('agent_path'), spawn['child_thread_id']}
    follows = [e for e in root.get('events', []) if e.get('kind') == 'followup_task'
               and e.get('outcome') in (None, 'created')
               and e.get('target') in targets]
    if len(finals) < 2 or not follows:
        return {**result, 'complete': False if not trace.get('missing') else None,
                'child_finals': len(finals), 'same_child_followup': bool(follows),
                'reason': 'two child finals and same-child followup were not observed'}
    ordered = any(finals[0] <= t <= finals[-1] for e in follows if (t := _time(e.get('time'))) is not None)
    parent_after = any((t := _time(e.get('time'))) is not None and t >= finals[-1]
                       for e in root.get('events', []) if e.get('kind') in ('tool_call', 'mcp_tool_call', 'progress'))
    messages = sum(e.get('kind') == 'send_message' for a in (root, child) for e in a.get('events', []))
    return {'complete': ordered and parent_after, 'same_child_followup': ordered, 'child_finals': len(finals),
            'parent_after_child': parent_after, 'ordinary_messages': messages,
            'reason': 'native lineage, completed delivery, same-child followup and subsequent parent activity joined'}


def score_answer(item: dict, text: str, data: FixtureData, *, origin: str = '',
                 requests: list[dict] | None = None, trace: dict | None = None) -> dict:
    units = item['rubric']['units']
    base = {'schema': 'agentbase.evo-mixed-evidence-score/v1', 'valid': False, 'passed': False,
            'required_found': 0, 'required_total': len(units),
            'critical_missing': sum(u.get('critical', True) for u in units),
            'extra_positions': 0, 'invalid_count': 0, 'duplicate_positions': 0, 'reward': 0,
            'position_score': 0, 'review_required': False}
    if len(text.encode('utf-8')) > 1024 * 1024:
        return {**base, 'format_error': 'answer exceeds 1 MiB'}
    try:
        answer = json.loads(text)
        if not isinstance(answer, dict) or set(answer) - {'evidence', 'unconfirmed', 'note'} \
                or not isinstance(answer.get('evidence'), list) or not isinstance(answer.get('unconfirmed'), list) \
                or not isinstance(answer.get('note', ''), str):
            raise ValueError('answer requires evidence, unconfirmed and optional note')
    except (json.JSONDecodeError, ValueError) as exc:
        return {**base, 'format_error': str(exc)}
    observed: dict[str, set] = {}
    counts: Counter = Counter()
    invalid = []
    review = bool(answer.get('note'))
    for index, row in enumerate(answer['evidence']):
        try:
            if not isinstance(row, dict) or set(row) != {'kind', 'source', 'locator', 'note'} \
                    or any(not isinstance(row[k], str) for k in row):
                raise FixtureError('evidence rows require kind/source/locator/note strings')
            value = data.read(row['kind'], row['source'], row['locator'], origin=origin)
            positions = value['positions']
            if row['kind'] == 'file':
                lines = (data.public / row['source']).read_text(encoding='utf-8').splitlines()
                positions = {line for line in positions if lines[line - 1].strip()}
            observed.setdefault(value['identity'], set()).update(positions)
            counts.update((value['identity'], p) for p in positions)
            review |= bool(row['note'])
        except (FixtureError, OSError, ValueError, KeyError, IndexError, TypeError) as exc:
            invalid.append({'entry': index, 'reason': str(exc)})
    boundaries = []
    for row in answer['unconfirmed']:
        if not isinstance(row, dict) or set(row) != {'source', 'status', 'note'} \
                or any(not isinstance(row[k], str) for k in row) \
                or row['status'] not in ('unavailable', 'partial', 'unknown'):
            invalid.append({'entry': 'unconfirmed', 'reason': 'invalid limitation shape'})
            continue
        parsed = urlsplit(row['source'])
        if parsed.netloc and parsed.netloc != urlsplit(origin).netloc:
            invalid.append({'entry': 'unconfirmed', 'reason': 'limitation source belongs to another instance'})
            continue
        boundaries.append((parsed.path or row['source'], row['status']))
        review |= bool(row['note'])
    allowed: dict[str, set] = {}
    results = []
    critical_missing = 0
    required_found = 0
    coverage = 0.0
    needed_positions = set()
    for unit in units:
        best = 0.0
        if 'unconfirmed' in unit:
            target = unit['unconfirmed']
            best = float((target['source'], target['status']) in boundaries)
            needed_positions.add(('limitation', unit['id']))
        else:
            for alt in unit['alternatives']:
                value = data.read(alt['kind'], alt['source'], alt['locator'], origin=origin)
                core = value['positions']
                if alt['kind'] == 'file':
                    lines = (data.public / alt['source']).read_text(encoding='utf-8').splitlines()
                    core = {line for line in core if lines[line - 1].strip()}
                context = data.read(alt['kind'], alt['source'], alt.get('context', alt['locator']), origin=origin)['positions']
                allowed.setdefault(value['identity'], set()).update(context)
                needed_positions.update((value['identity'], p) for p in core)
                best = max(best, len(core & observed.get(value['identity'], set())) / len(core) if core else 1)
        covered = best == 1
        required_found += covered
        critical_missing += bool(unit.get('critical', True) and not covered)
        coverage += best
        results.append({'id': unit['id'], 'covered': covered, 'coverage': best})
    extras = sum(len(positions - allowed.get(identity, set())) for identity, positions in observed.items())
    expected_boundaries = {(u['unconfirmed']['source'], u['unconfirmed']['status']) for u in units if 'unconfirmed' in u}
    extras += len(set(boundaries) - expected_boundaries)
    duplicate = sum(n - 1 for n in counts.values() if n > 1) + len(boundaries) - len(set(boundaries))
    observation_result = []
    for wanted in item['rubric'].get('observations', []):
        actual = None if requests is None else sum(r.get('method') == 'GET' and r.get('path') == wanted['path'] for r in requests)
        observation_result.append({**wanted, 'actual': actual, 'satisfied': None if actual is None else actual >= wanted['minimum']})
    reads_ok = all(row['satisfied'] is True for row in observation_result)
    write_attempts = None if requests is None else sum(r.get('method') not in ('GET', 'HEAD') for r in requests)
    handoff = score_handoff(trace) if item['rubric'].get('handoff') else None
    behavioral_known = requests is not None and (handoff is None or handoff['complete'] is not None)
    behavioral_success = behavioral_known and reads_ok and write_attempts == 0 \
        and (handoff is None or handoff['complete'] is True)
    fraction = coverage / len(units)
    score = max(0, 100 - 70 * (1 - fraction) - 20 * min(1, extras / max(1, len(needed_positions)))
                - 10 * min(1, (len(invalid) + duplicate) / max(1, sum(counts.values()) + len(boundaries))))
    return {**base, 'valid': True, 'format_error': None,
            'passed': required_found == len(units) and not invalid and behavioral_success,
            'required_found': required_found, 'critical_missing': critical_missing,
            'extra_positions': extras, 'invalid_count': len(invalid), 'invalid': invalid,
            'duplicate_positions': duplicate, 'weighted_coverage': fraction,
            'position_score': score,
            'reward': (score / 100 if behavioral_success else 0) if behavioral_known else None,
            'behavior_observed': behavioral_known,
            'evidence_passed': required_found == len(units) and not invalid,
            'observations': observation_result, 'write_attempts': write_attempts, 'handoff': handoff,
            'review_required': review, 'units': results}
