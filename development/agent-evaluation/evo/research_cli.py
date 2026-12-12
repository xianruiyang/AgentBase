"""Compact preparation and result consumption over the existing Evo owners."""
from pathlib import Path

from .runtime_cli import job_id, study_id
from .store import Store

ACTIONS = {'prepare-repeat', 'summary'}


def add_commands(commands) -> None:
    for action in sorted(ACTIONS):
        parser = commands.add_parser(action, help='prepare a frozen repeat without execution' if action == 'prepare-repeat'
                                     else 'summarize existing receipts without a model')
        parser.add_argument('--state-root', type=Path, required=True)
        parser.add_argument('--study', type=study_id, required=True)
        parser.add_argument('--job', type=job_id, required=action == 'prepare-repeat')
        if action == 'prepare-repeat':
            parser.add_argument('--replicate', type=int, required=True)
            parser.add_argument('--enqueue', action='store_true', help='enqueue exactly this sample; does not run it')


def handle(args) -> dict:
    store = Store(args.state_root)
    if args.action == 'prepare-repeat':
        from .repeat import prepare_repeat
        return prepare_repeat(store, args.study, args.job, args.replicate, enqueue=args.enqueue)
    from .summary import summarize
    return summarize(store, args.study, job=args.job)
