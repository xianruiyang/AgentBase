from __future__ import annotations

import json
from pathlib import Path

from .code_reading_catalog import import_catalog, load_catalog
from .spec import EvoError

ACTIONS = {'code-reading-import', 'code-reading-score'}


def add_commands(commands):
    command = commands.add_parser('code-reading-import', help='freeze prepared code-reading snapshots and task answers')
    command.add_argument('--source', type=Path, required=True)
    command.add_argument('--snapshot-root', type=Path, required=True)
    command.add_argument('--output', type=Path, required=True)
    score = commands.add_parser('code-reading-score', help='score saved locations against a frozen catalog without a model')
    score.add_argument('--catalog', type=Path, required=True)
    score.add_argument('--snapshot-root', type=Path, required=True)
    score.add_argument('--item', required=True)
    score.add_argument('--answer', type=Path, required=True)
    score.add_argument('--answer-format', choices=('flat-v1', 'file-groups-v1', 'file-notes-v1', 'path-tree-v1'), default='flat-v1')


def handle(args):
    if args.action == 'code-reading-score':
        from .code_reading_adapter import grade_attempt
        catalog = load_catalog(args.catalog)
        matches = [item for item in catalog['items'] if item['id'] == args.item]
        if not matches:
            raise EvoError('item is absent from code-reading catalog')
        item = matches[0]
        if args.output and args.output.resolve().is_relative_to(args.snapshot_root.resolve()):
            raise EvoError('score output must stay outside the frozen snapshots')
        binding = {'snapshot_root': str(args.snapshot_root.resolve()), 'workspace': item['workspace'],
                   'snapshot': catalog['snapshots'][item['workspace']], 'answer_format': args.answer_format}
        result = grade_attempt(item, binding, args.answer)
        return {**result['score'], 'item': item['id'], 'catalog_version': catalog['version'],
                'values': result['values'], 'model_invoked': False}
    if args.output.exists():
        raise EvoError('code-reading import output already exists')
    catalog = import_catalog(args.source, args.snapshot_root)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open('x', encoding='utf-8', newline='\n') as handle:
        json.dump(catalog, handle, indent=2, ensure_ascii=False)
        handle.write('\n')
    return {'schema': 'agentbase-evo-code-reading-import/v1', 'output': str(args.output.resolve()),
            'id': catalog['id'], 'item_count': len(catalog['items']),
            **({'evidence_units': sum(len(item['position_rubric']['units']) for item in catalog['items'])}
               if any('position_rubric' in item for item in catalog['items']) else
               {'required_locations': sum(len(item['required_locations']) for item in catalog['items'])}),
            'queued': False, 'executed': False}
