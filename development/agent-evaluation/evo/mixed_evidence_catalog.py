"""Task-only catalogs for frozen, project-local read-only evidence scenarios."""
from __future__ import annotations

import copy
import hashlib
import re
from pathlib import Path
from typing import Any

from .code_reading_catalog import snapshot_inventory
from .spec import EvoError, read_json

SOURCE_SCHEMA = 'agentbase.mixed-evidence-source/v1'
CATALOG_SCHEMA = 'agentbase-evo-mixed-evidence-catalog/v1'
PROTOCOL = 'mixed-evidence/v1'
KINDS = {'file', 'url', 'command', 'kb'}


def relative_path(root: Path, value: str) -> Path:
    if not isinstance(value, str) or not value or '\\' in value:
        raise EvoError('mixed-evidence paths must be nonempty /-separated relative paths')
    path = Path(value)
    if path.is_absolute() or ':' in value or any(p in ('', '.', '..') for p in value.split('/')):
        raise EvoError('mixed-evidence path leaves its declared root')
    target = root / path
    cursor = root
    for part in path.parts:
        cursor /= part
        if cursor.is_symlink() or (cursor.exists() and cursor.is_junction()):
            raise EvoError('mixed-evidence inputs must not traverse links')
    if not target.resolve().is_relative_to(root.resolve()):
        raise EvoError('mixed-evidence input leaves its declared root')
    return target


def validate_item(item: Any) -> None:
    required = {'id', 'family', 'environment', 'prompt', 'rubric'}
    optional = {'supporting'}
    if not isinstance(item, dict) or not required <= set(item) or set(item) - required - optional:
        raise EvoError('mixed-evidence item must contain task, environment and rubric fields only')
    for field in ('id', 'family', 'environment', 'prompt'):
        if not isinstance(item[field], str) or not item[field].strip():
            raise EvoError(f'mixed-evidence item {field} must be nonempty')
    if 'supporting' in item and (not isinstance(item['supporting'], list)
                                or any(not isinstance(s, str) for s in item['supporting'])):
        raise EvoError('mixed-evidence supporting must be text entries')
    rubric = item['rubric']
    if not isinstance(rubric, dict) or set(rubric) - {'units', 'observations', 'handoff'}:
        raise EvoError('mixed-evidence rubric has unknown fields')
    units = rubric.get('units')
    if not isinstance(units, list) or not units:
        raise EvoError('mixed-evidence rubric requires nonempty units')
    seen = set()
    for unit in units:
        if not isinstance(unit, dict) or set(unit) - {'id', 'critical', 'alternatives', 'unconfirmed'}:
            raise EvoError('mixed-evidence rubric unit has unknown fields')
        if not isinstance(unit.get('id'), str) or not unit['id'] or unit['id'] in seen:
            raise EvoError('mixed-evidence unit ids must be unique')
        seen.add(unit['id'])
        if not isinstance(unit.get('critical', True), bool):
            raise EvoError('mixed-evidence critical must be boolean')
        alternatives = unit.get('alternatives', [])
        if not isinstance(alternatives, list):
            raise EvoError('mixed-evidence alternatives must be a list')
        if bool(alternatives) == bool(unit.get('unconfirmed')):
            raise EvoError('mixed-evidence unit requires alternatives or an unconfirmed boundary')
        for alt in alternatives:
            if not isinstance(alt, dict) or set(alt) - {'kind', 'source', 'locator', 'context'}:
                raise EvoError('mixed-evidence alternative has unknown fields')
            if alt.get('kind') not in KINDS or any(not isinstance(alt.get(k), str) for k in ('source', 'locator')):
                raise EvoError('mixed-evidence alternative needs kind, source and locator')
            if 'context' in alt and not isinstance(alt['context'], str):
                raise EvoError('mixed-evidence context must be a locator string')
        if 'unconfirmed' in unit:
            boundary = unit['unconfirmed']
            if not isinstance(boundary, dict) or set(boundary) != {'source', 'status'} \
                    or not isinstance(boundary['source'], str) or boundary['status'] not in ('unavailable', 'partial', 'unknown'):
                raise EvoError('mixed-evidence unconfirmed needs source and a bounded status')
    if not isinstance(rubric.get('observations', []), list):
        raise EvoError('mixed-evidence observations must be a list')
    for observation in rubric.get('observations', []):
        if not isinstance(observation, dict) or set(observation) != {'path', 'minimum'} \
                or not isinstance(observation['path'], str) or type(observation['minimum']) is not int \
                or observation['minimum'] < 1:
            raise EvoError('mixed-evidence observations require request path and positive minimum')
    if rubric.get('handoff') not in (None, True):
        raise EvoError('mixed-evidence handoff must be true when selected')


def _validate_structure(value: dict, schema: str) -> None:
    expected = {'schema', 'id', 'version', 'items', 'groups'}
    if schema == CATALOG_SCHEMA:
        expected |= {'source_sha256', 'environments'}
    if value.get('schema') != schema or set(value) != expected:
        raise EvoError(f'mixed-evidence document must use {schema} and its declared fields')
    if any(not isinstance(value.get(k), str) or not value[k] for k in ('id', 'version')):
        raise EvoError('mixed-evidence id/version must be nonempty')
    if not isinstance(value['items'], list) or not value['items']:
        raise EvoError('mixed-evidence items must be nonempty')
    ids = set()
    for item in value['items']:
        validate_item(item)
        if item['id'] in ids:
            raise EvoError('duplicate mixed-evidence item')
        ids.add(item['id'])
    groups = value['groups']
    if not isinstance(groups, list) or not groups:
        raise EvoError('mixed-evidence groups must be nonempty')
    group_ids = set()
    for group in groups:
        if not isinstance(group, dict) or set(group) != {'id', 'items'} \
                or not isinstance(group['id'], str) or not group['id'] or group['id'] in group_ids \
                or not isinstance(group['items'], list) or not group['items'] \
                or any(not isinstance(i, str) for i in group['items']) \
                or len(group['items']) != len(set(group['items'])) or not set(group['items']) <= ids:
            raise EvoError('invalid mixed-evidence group')
        group_ids.add(group['id'])


def import_catalog(source_path: Path, asset_root: Path, project_root: Path) -> dict:
    source = read_json(source_path)
    _validate_structure(source, SOURCE_SCHEMA)
    if asset_root.is_symlink() or (asset_root.exists() and asset_root.is_junction()):
        raise EvoError('mixed-evidence asset root must not be a link')
    asset_root = asset_root.resolve()
    if not asset_root.is_relative_to(project_root.resolve()) or not asset_root.is_dir():
        raise EvoError('mixed-evidence assets must be prepared inside the project')
    from .mixed_evidence_fixture import FixtureData, FixtureError
    environments = {}
    for item in source['items']:
        root = relative_path(asset_root, item['environment'])
        if item['environment'] not in environments:
            try:
                FixtureData(root)
            except (FixtureError, OSError, ValueError) as exc:
                raise EvoError(f'invalid mixed-evidence environment {item["environment"]}: {exc}') from exc
            environments[item['environment']] = snapshot_inventory(root)
    result = {**copy.deepcopy(source), 'schema': CATALOG_SCHEMA,
              'source_sha256': hashlib.sha256(source_path.read_bytes()).hexdigest(), 'environments': environments}
    validate_catalog(result)
    return result


def validate_catalog(value: dict) -> dict:
    _validate_structure(value, CATALOG_SCHEMA)
    if not isinstance(value['source_sha256'], str) or not re.fullmatch('[0-9a-f]{64}', value['source_sha256']):
        raise EvoError('mixed-evidence source identity is invalid')
    if not isinstance(value['environments'], dict) or not value['environments']:
        raise EvoError('mixed-evidence catalog needs environment identities')
    for item in value['items']:
        inventory = value['environments'].get(item['environment'])
        if not isinstance(inventory, dict) or set(inventory) != {'files', 'file_count', 'bytes', 'tree_sha256'}:
            raise EvoError('mixed-evidence catalog environment identity is invalid')
        files = inventory['files']
        if not isinstance(files, list) or not files or inventory['file_count'] != len(files):
            raise EvoError('mixed-evidence environment inventory is invalid')
        seen = set()
        for entry in files:
            if not isinstance(entry, dict) or set(entry) != {'path', 'bytes', 'sha256'} \
                    or type(entry['bytes']) is not int or entry['bytes'] < 0 \
                    or not isinstance(entry['sha256'], str) or not re.fullmatch('[0-9a-f]{64}', entry['sha256']):
                raise EvoError('mixed-evidence file identity is invalid')
            relative_path(Path('.'), entry['path'])
            if entry['path'] in seen:
                raise EvoError('duplicate mixed-evidence inventory path')
            seen.add(entry['path'])
        payload = '\n'.join(f"{e['path']}\0{e['bytes']}\0{e['sha256']}" for e in files).encode('utf-8')
        if sum(e['bytes'] for e in files) != inventory['bytes'] \
                or hashlib.sha256(payload).hexdigest() != inventory['tree_sha256']:
            raise EvoError('mixed-evidence environment aggregate identity differs')
    return value


def load_catalog(path: Path, expected_sha256: str | None = None) -> dict:
    if expected_sha256 and hashlib.sha256(path.read_bytes()).hexdigest() != expected_sha256:
        raise EvoError('mixed-evidence catalog identity changed')
    return validate_catalog(read_json(path))


def resolve_catalog(spec: dict, spec_path: Path) -> dict:
    evaluations = spec.get('evaluations', {})
    if not isinstance(evaluations, dict) or 'catalog' not in evaluations:
        return spec
    binding = evaluations['catalog']
    if not isinstance(binding, dict) or set(binding) != {'source', 'sha256'}:
        raise EvoError('evaluations.catalog requires source and sha256')
    path = (spec_path.parent / binding['source']).resolve()
    if read_json(path).get('schema') != CATALOG_SCHEMA:
        return spec
    if set(evaluations) - {'catalog', 'observations'}:
        raise EvoError('mixed-evidence catalog cannot coexist with inline items/groups')
    catalog = load_catalog(path, binding['sha256'])
    configured = spec.get('runtime', {}).get('mixed_evidence', {})
    if not isinstance(configured, dict) or set(configured) - {'asset_root'}:
        raise EvoError('runtime.mixed_evidence only selects an asset_root')
    root = configured.get('asset_root')
    if root is not None and not Path(root).is_absolute():
        raise EvoError('mixed-evidence asset_root must be absolute')
    result = copy.deepcopy(spec)
    result['evaluations'] = {'items': [], 'groups': copy.deepcopy(catalog['groups'])}
    for item in catalog['items']:
        inventory = catalog['environments'][item['environment']]
        result['evaluations']['items'].append({
            **copy.deepcopy(item), 'input_version': inventory['tree_sha256'], 'protocol': PROTOCOL,
            'observations': copy.deepcopy(evaluations.get('observations', [])),
            'runtime': {'mixed_evidence': {**({'asset_root': root} if root else {}),
                         'environment': item['environment'], 'snapshot': copy.deepcopy(inventory)}},
        })
    result['catalog_source'] = {'source': str(path), 'sha256': binding['sha256']}
    return result
