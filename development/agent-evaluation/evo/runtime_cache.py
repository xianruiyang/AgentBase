"""Lossless archival of ended Codex attempts' fixed cache directories.

The archive owns immutable file contents, not evaluation results. Original paths
remain readable; mutable caches of running attempts are never shared.
"""
from __future__ import annotations

import hashlib
import json
import math
import os
import sqlite3
import stat
import subprocess
import time
from contextlib import ExitStack
from pathlib import Path
from typing import Any

from evaluation_core import write_json_atomic
from .skill_cache import projection_lock
from .spec import EvoError

SCHEMA = "agentbase-evo-runtime-cache/v1"
ARCHIVE_DIR = "runtime-cache-archive"
TERMINAL_RESULTS = {"completed", "failed", "cancelled", "precondition_failed"}
TERMINAL_STATES = {"completed", "failed", "cancelled", "awaiting_human"}
CACHE_PATHS = (Path("plugins/cache"), Path("cache/remote_plugin_catalog"))
MAX_LINKS = 1024  # one archive name plus at most 1023 original names


def storage_bytes(path: Path, info=None) -> int:
    """Count compressed bytes transparently; ordinary files keep the fast path."""
    info = info or path.stat()
    if not info.st_file_attributes & stat.FILE_ATTRIBUTE_COMPRESSED:
        return info.st_size
    import ctypes
    from ctypes import wintypes
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    query = kernel.GetCompressedFileSizeW
    query.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(wintypes.DWORD)]
    query.restype = wintypes.DWORD
    high = wintypes.DWORD()
    ctypes.set_last_error(0)
    low = query(str(path), ctypes.byref(high))
    error = ctypes.get_last_error()
    if low == 0xFFFFFFFF and error:
        raise ctypes.WinError(error)
    return (high.value << 32) | low


def _reparse(path: Path) -> bool:
    return bool(path.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def _safe_chain(path: Path, root: Path) -> None:
    if not path.is_relative_to(root):
        raise EvoError("runtime cache path is outside its managed root")
    cursor = root
    for part in (None, *path.relative_to(root).parts):
        if part is not None:
            cursor /= part
        if os.path.lexists(cursor) and _reparse(cursor):
            raise EvoError(f"runtime cache path crosses a reparse point: {cursor}")


def _digest(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _identity(path: Path) -> tuple[int, int]:
    info = path.stat()
    return info.st_dev, info.st_ino


def _state_root_for_attempt(root: Path, attempt: Path) -> Path:
    for parent in (attempt, *attempt.parents):
        if not parent.is_relative_to(root):
            break
        if (parent / "evo.sqlite3").is_file():
            return parent
    return root


def _attempt_state(root: Path, attempt: Path) -> tuple[str, str]:
    if os.path.lexists(attempt / "codex-runtime-home/auth.json"):
        return "protected", "runtime authentication is still present"
    try:
        receipt = json.loads((attempt / "receipt.json").read_text(encoding="utf-8"))
        raw = json.loads((attempt / "codex-result.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return "protected", "terminal receipt and raw result must both be readable"
    if not isinstance(receipt, dict) or not isinstance(raw, dict) or raw.get("status") not in TERMINAL_RESULTS:
        return "protected", "raw result does not prove subject termination"
    state_root = _state_root_for_attempt(root, attempt)
    database = state_root / "evo.sqlite3"
    if database.is_file():
        job = next((p.name for p in (attempt, *attempt.parents)
                    if p.is_relative_to(state_root) and p.name.startswith("j") and p.name[1:].isdigit()), None)
        if job is None:
            return "protected", "cannot bind attempt to its state database"
        try:
            with sqlite3.connect(database.as_uri() + "?mode=ro", uri=True) as db:
                row = db.execute("SELECT state FROM jobs WHERE id=?", (int(job[1:]),)).fetchone()
        except sqlite3.Error as exc:
            return "protected", f"cannot read job state: {exc}"
        if row is None or row[0] not in TERMINAL_STATES:
            return "protected", f"job state is {row[0] if row else 'unknown'}"
        return "eligible", str(row[0])
    return "eligible", "terminal evidence without a state database"


def _walk_files(root: Path, base: Path) -> list[Path]:
    _safe_chain(base, root)
    result: list[Path] = []
    stack = [base]
    while stack:
        with os.scandir(stack.pop()) as entries:
            for entry in entries:
                path = Path(entry.path)
                if _reparse(path):
                    raise EvoError(f"runtime cache contains a reparse point: {path}")
                if entry.is_dir(follow_symlinks=False):
                    stack.append(path)
                elif entry.is_file(follow_symlinks=False):
                    result.append(path)
    return sorted(result, key=lambda item: str(item).casefold())


def _discover(root: Path, only_attempt: Path | None = None) -> list[tuple[Path, Path]]:
    found: list[tuple[Path, Path]] = []
    if only_attempt is not None:
        only_attempt = only_attempt.absolute()
        _safe_chain(only_attempt, root)
        homes = [only_attempt / "codex-runtime-home"]
    else:
        homes, stack = [], [root]
        while stack:
            with os.scandir(stack.pop()) as entries:
                for entry in entries:
                    path = Path(entry.path)
                    if not entry.is_dir(follow_symlinks=False) or _reparse(path):
                        continue
                    if entry.name == "codex-runtime-home":
                        homes.append(path)
                    elif entry.name != ARCHIVE_DIR and not entry.name.startswith(("work", ".")):
                        stack.append(path)
    for home in homes:
        for relative in CACHE_PATHS:
            cache = home / relative
            _safe_chain(cache, root)
            if cache.is_dir():
                found.append((cache, home.parent))
    return sorted(found, key=lambda item: str(item[0]).casefold())


class RuntimeCache:
    def __init__(self, root: Path):
        requested = root.absolute()
        if not requested.is_dir():
            raise EvoError("runtime cache root must be an existing directory")
        _safe_chain(requested, Path(requested.anchor))
        self.root = requested.resolve()
        self.archive = self.root / ARCHIVE_DIR
        self.files = self.archive / "files"
        self.manifest = self.archive / "manifest.json"
        _safe_chain(self.files, self.root)

    def _archive_shards(self, digest: str) -> list[Path]:
        directory = self.files / digest
        _safe_chain(directory, self.root)
        shards = sorted(directory.glob("*.bin")) if directory.is_dir() else []
        for shard in shards:
            if _reparse(shard) or not shard.is_file():
                raise EvoError("archive contains a nonregular shard")
        return shards

    def plan(self, *, only_attempt: Path | None = None) -> dict[str, Any]:
        candidates, protected = [], []
        groups: dict[str, list[dict[str, Any]]] = {}
        hashed: dict[tuple[int, int], str] = {}
        physical_bytes = 0
        for cache, attempt in _discover(self.root, only_attempt):
            disposition, reason = _attempt_state(self.root, attempt)
            record = {"cache": str(cache), "attempt": str(attempt), "kind": cache.relative_to(attempt / "codex-runtime-home").as_posix(), "reason": reason}
            if disposition == "protected":
                protected.append(record)
                continue
            files = []
            for path in _walk_files(self.root, cache):
                info = path.stat()
                identity = (info.st_dev, info.st_ino)
                if identity not in hashed:
                    hashed[identity] = _digest(path)
                    physical_bytes += storage_bytes(path, info)
                item = {"path": str(path), "bytes": info.st_size, "mtime_ns": info.st_mtime_ns,
                        "device": info.st_dev, "inode": info.st_ino, "links": info.st_nlink,
                        "storage_bytes": storage_bytes(path, info),
                        "sha256": hashed[identity]}
                files.append(item)
                groups.setdefault(item["sha256"], []).append(item)
            candidates.append({**record, "files": files, "file_count": len(files), "bytes": sum(f["bytes"] for f in files)})
        reclaimable, linked_bytes, existing_links = 0, 0, 0
        for digest, values in groups.items():
            shards = self._archive_shards(digest)
            identities = {_identity(shard) for shard in shards}
            existing_links += sum(max(0, shard.stat().st_nlink - 1) for shard in shards)
            new_identities: dict[tuple[int, int], dict] = {}
            for item in values:
                identity = (item["device"], item["inode"])
                item["already_linked"] = identity in identities
                if item["already_linked"]:
                    linked_bytes += item["bytes"]
                else:
                    new_identities[identity] = item
            names: dict[tuple[int, int], int] = {}
            for item in values:
                key = (item["device"], item["inode"])
                names[key] = names.get(key, 0) + 1
            reclaimable_allocations = sum(item["storage_bytes"] for key, item in new_identities.items() if item["links"] == names[key])
            capacity = sum(MAX_LINKS - shard.stat().st_nlink for shard in shards)
            new_names = sum(not item["already_linked"] for item in values)
            extra_shards = math.ceil(max(0, new_names - capacity) / (MAX_LINKS - 1))
            retained_bytes = extra_shards * max(item["storage_bytes"] for item in values)
            reclaimable += max(0, reclaimable_allocations - retained_bytes)
        return {"schema": SCHEMA, "root": str(self.root), "archive": str(self.archive),
                "candidates": candidates, "protected": protected, "candidate_count": len(candidates),
                "file_count": sum(c["file_count"] for c in candidates), "bytes": sum(c["bytes"] for c in candidates),
                "physical_bytes": physical_bytes, "unique_files": len(groups),
                "already_linked_bytes": linked_bytes, "existing_archive_links": existing_links,
                "reclaimable_bytes": reclaimable}

    def apply(self, *, only_attempt: Path | None = None) -> dict[str, Any]:
        caches = _discover(self.root, only_attempt)
        lock_roots = {self.root, *(_state_root_for_attempt(self.root, attempt) for _, attempt in caches)}
        with ExitStack() as locks:
            for root in sorted(lock_roots, key=lambda p: str(p).casefold()):
                locks.enter_context(projection_lock(root))
            plan = self.plan(only_attempt=only_attempt)
            _safe_chain(self.files, self.root)
            if self.manifest.exists():
                prior = json.loads(self.manifest.read_text(encoding="utf-8"))
                if prior.get("schema") != SCHEMA:
                    raise EvoError("runtime cache archive has an invalid manifest")
            if not plan["file_count"]:
                return {**plan, "applied": True, "operations": 0, "manifest": None, "reclaimed_bytes": 0}
            self.files.mkdir(parents=True, exist_ok=True)
            journal = self.archive / "manifest.journal"
            _safe_chain(journal, self.root)
            groups: dict[str, list[dict]] = {}
            for candidate in plan["candidates"]:
                for item in candidate["files"]:
                    groups.setdefault(item["sha256"], []).append(item)
            operations = reclaimed = 0
            compression_targets: list[Path] = []
            with journal.open("a", encoding="utf-8") as log:
                for digest, values in groups.items():
                    shards = self._archive_shards(digest)
                    for shard in shards:
                        if _digest(shard) != digest:
                            raise EvoError("runtime cache archive content does not match its identity")
                    names: dict[tuple[int, int], int] = {}
                    for item in values:
                        key = (item["device"], item["inode"])
                        names[key] = names.get(key, 0) + 1
                    for index, item in enumerate(values):
                        source = Path(item["path"])
                        _safe_chain(source, self.root)
                        info = source.stat()
                        if (info.st_size, info.st_mtime_ns, info.st_dev, info.st_ino) != (item["bytes"], item["mtime_ns"], item["device"], item["inode"]):
                            raise EvoError(f"cache changed after planning: {source}")
                        if item["already_linked"]:
                            continue
                        if item["links"] > names[(item["device"], item["inode"])]:
                            plan["protected"].append({"file": str(source), "reason": "unmanaged hardlink owner"})
                            continue
                        shard = next((p for p in shards if p.stat().st_nlink < MAX_LINKS), None)
                        create = shard is None
                        if create:
                            directory = self.files / digest
                            directory.mkdir(parents=True, exist_ok=True)
                            shard = directory / f"{len(shards):04d}.bin"
                        log.write(json.dumps({"source": str(source.relative_to(self.root)), "archive": str(shard.relative_to(self.root)),
                                              "sha256": digest, "bytes": info.st_size}, separators=(",", ":")) + "\n")
                        log.flush()
                        if create:
                            os.link(source, shard)
                            shards.append(shard)
                            os.chmod(shard, stat.S_IREAD)
                        else:
                            source_storage = storage_bytes(source, info)
                            temporary = source.with_name(f".{source.name}.{os.getpid()}.{index}.link")
                            if os.path.lexists(temporary):
                                raise EvoError(f"interrupted cache link requires inspection: {temporary}")
                            try:
                                os.link(shard, temporary)
                                readonly = not bool(info.st_mode & stat.S_IWRITE)
                                if readonly:
                                    os.chmod(source, stat.S_IREAD | stat.S_IWRITE)
                                try:
                                    os.replace(temporary, source)
                                except BaseException:
                                    if readonly:
                                        os.chmod(source, stat.S_IREAD)
                                    raise
                                if info.st_nlink == 1:
                                    reclaimed += source_storage
                            finally:
                                if temporary.exists():
                                    os.chmod(temporary, stat.S_IREAD | stat.S_IWRITE)
                                    temporary.unlink()
                                    os.chmod(shard, stat.S_IREAD)
                            os.chmod(shard, stat.S_IREAD)
                        operations += 1
                    # Catalog variants differ in content, so hardlinks alone
                    # cannot converge them. NTFS compression preserves the exact
                    # bytes and normal file reads, including every old path.
                    if values[0]["bytes"] >= 64 * 1024 and any("remote_plugin_catalog" in Path(v["path"]).parts for v in values):
                        compression_targets.extend(p for p in shards if not p.stat().st_file_attributes & stat.FILE_ATTRIBUTE_COMPRESSED)
                log.flush()
                os.fsync(log.fileno())
            compressed_savings = 0
            compression_errors = []
            for offset in range(0, len(compression_targets), 24):
                batch = compression_targets[offset:offset + 24]
                before = sum(storage_bytes(p) for p in batch)
                try:
                    result = subprocess.run(["compact.exe", "/C", "/Q", *map(str, batch)],
                                            capture_output=True, timeout=120, check=False)
                    if result.returncode:
                        compression_errors.append({"batch": offset // 24, "exit_code": result.returncode})
                except (OSError, subprocess.TimeoutExpired) as exc:
                    compression_errors.append({"batch": offset // 24, "error": type(exc).__name__})
                compressed_savings += max(0, before - sum(storage_bytes(p) for p in batch))
            write_json_atomic(self.manifest, {"schema": SCHEMA, "root": str(self.root), "archive": str(self.archive),
                                               "journal": journal.name, "updated": time.time()})
            return {**plan, "applied": True, "operations": operations, "manifest": str(self.manifest),
                    "reclaimed_bytes": reclaimed + compressed_savings, "compression_saved_bytes": compressed_savings,
                    "compression_errors": compression_errors}
