"""Prepare one explicit replicate from a stored job; never launch a subject."""
from __future__ import annotations

import copy
import os
import time
from pathlib import Path

from . import runtime
from .spec import EvoError, MAX_REPLICATES, read_json
from .store import Store


def verify_cli(reference: dict) -> None:
    import agentbase_codex
    explicit = os.environ.get('AGENTBASE_CODEX_EXECUTABLE_PATH')
    current = agentbase_codex.resolve_codex_identity(Path(explicit) if explicit else None)
    if any(current.get(key) != reference.get(key) for key in ('path', 'sha256', 'version')):
        raise EvoError('Codex CLI differs from the source receipt; submit a new study instead of a frozen repeat')


def prepare_repeat(store: Store, study: int, job: int, replicate: int, *, enqueue: bool = False) -> dict:
    started = time.monotonic()
    if type(replicate) is not int or not 1 <= replicate <= MAX_REPLICATES:
        raise EvoError(f'replicate must be an integer from 1 to {MAX_REPLICATES}')
    baseline = store.study(study)
    source = next((row for row in store.jobs(study) if row['id'] == job), None)
    if source is None:
        raise EvoError(f'j{job} does not belong to s{study}')
    if replicate <= source['plan']['replicate']:
        raise EvoError('choose a replicate greater than the source job; use results for existing samples')
    project, work = Path(baseline['project']), Path(baseline['work'])
    runtime.check_roots(project, store.root, work)
    plan = copy.deepcopy(source['plan'])
    frozen_runtime = plan['runtime']
    cli_version = None
    if frozen_runtime['adapter'] == 'codex':
        if not source.get('receipt'):
            raise EvoError('a Codex frozen repeat requires a source receipt with the actual CLI identity')
        reference = read_json(runtime.inside(store.root, source['receipt'])).get('codex', {}).get('codex', {})
        if not all(reference.get(key) for key in ('path', 'sha256', 'version')):
            raise EvoError('source receipt lacks the actual CLI identity')
        verify_cli(reference)
        plan['repeat_cli_identity'] = reference
        cli_version = reference['version']
    roots = runtime.candidate_roots(store, frozen_runtime, project, work)
    current = runtime.execution_sources(baseline['spec'], plan, project, roots)
    if current != plan['source_inventory']:
        changed = sorted(key for key in current.keys() | plan['source_inventory'].keys()
                         if current.get(key) != plan['source_inventory'].get(key))
        raise EvoError('frozen sources changed: ' + ', '.join(changed) + '; restore inputs or submit a new study')
    recipe = runtime.execution_recipe(frozen_runtime['adapter'], project,
                                      swe=frozen_runtime.get('swe') is not None,
                                      code_reading=frozen_runtime.get('code_reading') is not None)
    if recipe != plan['execution_recipe']:
        raise EvoError('execution recipe changed; submit a new study instead of claiming a frozen repeat')
    if frozen_runtime.get('code_reading') is not None:
        from .code_reading_adapter import validate_binding, validate_roots
        if validate_binding(frozen_runtime) != frozen_runtime['code_reading']:
            raise EvoError('frozen code-reading input changed')
        validate_roots(frozen_runtime['code_reading'], state_root=store.root, work_root=work)
    if frozen_runtime.get('swe') is not None:
        from .swe_adapter import validate_runtime
        if validate_runtime(frozen_runtime, project_root=project, evo_state_root=store.root,
                            evo_work_root=work) != frozen_runtime['swe']:
            raise EvoError('frozen SWE input changed')
    plan['replicate'] = replicate
    # The stored spec remains the baseline contract. The job plan records the
    # explicit single-job repeat selection and its provenance, not 1..N jobs.
    plan['repeat_source'] = {'study': study, 'job': job}
    item = next(item for item in baseline['spec']['evaluations']['items'] if item['id'] == plan['item'])
    plan['execution_identity'] = runtime.job_identity(baseline['spec'], plan, item)
    matches = [row for row in store.jobs() if row['identity'] == plan['execution_identity']]
    if matches:
        # Repeating the same preparation command is idempotent, including a
        # queued/failed/uncertain sample. Never silently spend on another one.
        existing = matches[0]
        target_study, target_job = existing['study'], existing['id']
    elif enqueue:
        target_study = store.submit(baseline['spec'], [plan], project, work)
        target_job = store.jobs(target_study)[0]['id']
    else:
        target_study = target_job = None
    return {
        'schema': 'agentbase-evo-repeat-preparation/v1',
        'source_study': f's{study}', 'source_job': f'j{job}',
        'study': f's{target_study}' if target_study else None,
        'job': f'j{target_job}' if target_job else None,
        'item': plan['item'], 'combination': plan['combination'], 'replicate': replicate,
        'input_check': 'matched', 'existing_sample': bool(matches),
        'cli_version': cli_version,
        'queued': bool(enqueue and not matches), 'model_invoked': False,
        'new_jobs': 0 if matches or not enqueue else 1,
        'runtime': {key: frozen_runtime.get(key) for key in
                    ('adapter', 'model', 'reasoning_effort', 'max_agents', 'timeout_seconds', 'token_reservation')},
        'preparation_seconds': round(time.monotonic() - started, 3),
        'next_action': 'inspect existing sample' if matches else 'run' if enqueue else 'prepare-repeat --enqueue',
    }
