from __future__ import annotations

from pathlib import Path

from .runtime_cache import RuntimeCache


ACTIONS = {"runtime-cache-preview", "runtime-cache-apply"}


def add_commands(commands):
    preview = commands.add_parser("runtime-cache-preview", help="preview safe convergence of completed Codex runtime caches")
    preview.add_argument("--root", type=Path, required=True, help="Evo state or legacy evidence root")
    apply = commands.add_parser("runtime-cache-apply", help="archive and hardlink completed Codex runtime cache files")
    apply.add_argument("--root", type=Path, required=True, help="Evo state or legacy evidence root")


def handle(args):
    cache = RuntimeCache(args.root)
    if args.action == "runtime-cache-preview":
        return {**cache.plan(), "operation": args.action, "applied": False}
    return {**cache.apply(), "operation": args.action}
