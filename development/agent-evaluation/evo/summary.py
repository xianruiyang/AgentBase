"""Derived summaries over frozen receipts and the existing public trace/usage owners."""
from __future__ import annotations

import time
from collections import Counter
from decimal import Decimal
from pathlib import Path

from . import runtime
from .spec import EvoError, read_json
from .store import Store

TOKEN_FIELDS = ('input_tokens', 'cached_input_tokens', 'cache_write_input_tokens',
                'output_tokens', 'reasoning_output_tokens', 'total_tokens')


def _usage(raw: dict) -> dict:
    return {key: raw.get(key) for key in TOKEN_FIELDS}


def _trace_summary(trace: dict) -> dict:
    streams = trace.get('observed', [])
    complete = bool(streams) and all(row.get('coverage', {}).get('complete_scan') is True for row in streams)
    events = [(number, event) for number, stream in enumerate(streams, 1) for event in stream.get('events', [])]
    counts = Counter(event.get('kind') for _, event in events)
    failures = []
    for number, event in events:
        if (event.get('kind') == 'command' and event.get('exit_code') not in (None, 0)) or (
                event.get('kind') == 'tool_call' and event.get('output_status') == 'failed'):
            failures.append({'agent': f'a{number}', 'kind': event['kind'], 'line': event['line'],
                             'end_line': event.get('end_line'), 'exit_code': event.get('exit_code')})
    unknown = sum(event.get('output_status') in (None, 'unknown', 'pending') for _, event in events
                  if event.get('kind') == 'tool_call')
    return {'complete_scan': complete,
            'tool_calls': counts.get('tool_call', 0 if complete else None),
            'commands': counts.get('command', 0 if complete else None),
            'failed_commands_observed': sum(row['kind'] == 'command' for row in failures),
            'failed_tool_calls_observed': sum(row['kind'] == 'tool_call' for row in failures),
            'unknown_tool_outcomes': unknown if streams else None,
            'failures': failures,
            'note': 'Tool calls and commands overlap; completed wrappers do not prove every nested operation succeeded.'}


def _align_trace(trace: dict, agents: list[dict]) -> dict:
    streams = trace.get('observed', [])
    aligned = []
    matched = set()
    for agent in agents:
        matches = [(index, stream) for index, stream in enumerate(streams)
                   if agent.get('thread_id') and stream.get('identity', {}).get('thread_id') == agent['thread_id']]
        if len(matches) == 1:
            matched.add(matches[0][0])
            aligned.append(matches[0][1])
        else:
            aligned.append({})
    return {**trace, 'observed': aligned, 'unmatched_streams': len(streams) - len(matched)}


def _model_groups(agents: list[dict]) -> list[dict]:
    grouped = {}
    for agent in agents:
        for group in agent.get('pricing_groups', []):
            key = group.get('model')
            entry = grouped.setdefault(key, {'model': key, 'request_count': 0,
                                             'usage': dict.fromkeys(TOKEN_FIELDS, 0), 'api_equivalent_usd': 0})
            for field in TOKEN_FIELDS:
                value = group.get('usage', {}).get(field)
                entry['usage'][field] = (entry['usage'][field] + value
                                        if entry['usage'][field] is not None and value is not None else None)
            for target, source in (('request_count', 'request_count'), ('api_equivalent_usd', 'cost_usd')):
                value = group.get(source)
                if target == 'api_equivalent_usd' and value is not None:
                    value = Decimal(str(value))
                entry[target] = entry[target] + value if entry[target] is not None and value is not None else None
    for entry in grouped.values():
        if entry['api_equivalent_usd'] is not None:
            entry['api_equivalent_usd'] = str(entry['api_equivalent_usd'])
    return list(grouped.values())


def summarize(store: Store, study: int, *, job: int | None = None) -> dict:
    started = time.monotonic()
    baseline = store.study(study)
    jobs = store.jobs(study)
    if job is not None:
        jobs = [row for row in jobs if row['id'] == job]
        if not jobs:
            raise EvoError(f'j{job} does not belong to s{study}')
    summaries = []
    for row in jobs:
        result = {'job': f'j{row["id"]}', 'item': row['plan']['item'],
                  'combination': row['plan']['combination'], 'replicate': row['plan']['replicate'],
                  'state': row['state'], 'reused_from': f'j{row["reused_from"]}' if row.get('reused_from') else None,
                  'new_tokens_charged_to_study': row.get('usage'), 'usage_complete': bool(row.get('usage_complete')),
                  'receipt': row.get('receipt'), 'error': row.get('error')}
        if not row.get('receipt'):
            result['metrics'] = None
            summaries.append(result)
            continue
        path = runtime.inside(store.root, row['receipt'])
        receipt = runtime._project_current_usage(store, row, read_json(path))
        raw = receipt.get('codex', {})
        # Reused jobs point at the original attempt, whose trace is also the
        # authority. Refresh old projections once; never rerun the subject.
        attempt = path.parent
        trace_path = attempt / 'codex-trace.json'
        trace = read_json(trace_path) if trace_path.is_file() else receipt.get('trace', {})
        if raw.get('agent_usage') and (not trace_path.is_file() or any(
                event.get('kind') == 'tool_call' and 'output_status' not in event
                for stream in trace.get('observed', []) for event in stream.get('events', []))):
            from .codex_adapter import refresh_codex_trace
            try:
                trace = refresh_codex_trace(project_root=Path(baseline['project']), attempt_root=attempt,
                                            installed_codex_root=None)['trace']
            except (OSError, ValueError) as exc:
                result['trace_refresh_error'] = str(exc)
        agents = raw.get('agent_usage', [])
        trace = _align_trace(trace, agents)
        observations = _trace_summary(trace)
        observations['unmatched_streams'] = trace['unmatched_streams']
        observations['complete_scan'] = observations['complete_scan'] and not trace['unmatched_streams']
        agent_rows = []
        for number, agent in enumerate(agents, 1):
            streams = trace.get('observed', [])
            stream = streams[number - 1] if number <= len(streams) else None
            agent_rows.append({'agent': f'a{number}', 'role': agent.get('agent_role'),
                               'models': sorted({g['model'] for g in agent.get('pricing_groups', []) if g.get('model')}),
                               'usage': _usage(agent.get('usage', {})), 'usage_complete': agent.get('usage_complete'),
                               'request_count': agent.get('request_count'),
                               'api_equivalent_usd': agent.get('api_equivalent_cost_usd'),
                               'pricing_complete': agent.get('pricing_complete'),
                               'trace': _trace_summary({'observed': [stream]} if stream else {}),
                               'source': f'{row["receipt"]}#codex/agent_usage/{number - 1}'})
        answer = attempt / 'codex-logs' / 'last-message.txt'
        final_tokens = None
        tokenizer = None
        if answer.is_file():
            try:
                import tiktoken
            except ImportError:
                pass
            else:
                tokenizer = 'o200k_base'
                final_tokens = len(tiktoken.get_encoding(tokenizer).encode(answer.read_text(encoding='utf-8'),
                                                                          disallowed_special=()))
        result.update(
            quality={key: value for key, value in receipt.get('values', {}).items() if key.startswith('quality.')},
            subject_seconds=receipt.get('subject_seconds'), lifecycle=store.lifecycle(row['id']),
            usage=_usage(raw.get('usage', {})), request_count=raw.get('api_equivalent_cost', {}).get('request_count'),
            api_equivalent_usd=raw.get('api_equivalent_cost', {}).get('total_usd'),
            pricing_complete=raw.get('api_equivalent_cost', {}).get('complete'),
            trace=observations, agents=agent_rows, models=_model_groups(agents),
            final_answer=str(answer) if answer.is_file() else None,
            final_answer_tokens=final_tokens, final_answer_tokenizer=tokenizer,
            semantic_review='not inferred from automatic location/reward checks',
        )
        summaries.append(result)
    from .grading import study_artifacts_with_model_grades
    from .scoring import score_artifacts
    scores = score_artifacts(baseline['spec'], study_artifacts_with_model_grades(store, study))
    return {'schema': 'agentbase-evo-summary/v1', 'study': f's{study}', 'job_count': len(summaries),
            'study_scores': scores,
            'jobs': summaries, 'model_invoked': False, 'summary_seconds': round(time.monotonic() - started, 3),
            'accounting': 'Cached input is part of input; reasoning output is part of output. '
                          'Reused receipt metrics describe the original execution, not new consumption. '
                          'Absent fields are unknown. API equivalent cost is not a subscription bill.'}
