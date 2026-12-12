"""Exclusive, stationary SWE workspaces which retain installed dependencies.

The pool is disposable work-root state. Per-attempt setup receipts, results and
traces remain in their original artifact roots and are never rewritten here.
"""

from __future__ import annotations

import os
import shutil
import stat
import sys
import time
from contextlib import contextmanager
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, Callable, Iterator, Mapping

from evaluation_core import (
    CaseLock, EvaluationError, canonical_bytes, create_workspace as cold_workspace,
    ensure_disjoint_roots, git_output, read_json, remove_managed_tree, require_task,
    require_within, run_capture, sha256_bytes, sha256_file, utc_now,
    verify_upstream_source, write_json_atomic,
)

SCHEMA = "agentbase.swe-dependency-workspace/v1"
POOL_NAME = "dependency-workspaces"


@contextmanager
def _pool_lock(pool: Path) -> Iterator[None]:
    # Only metadata allocation/release is serialized, never installation or use.
    deadline = time.monotonic() + 30
    while True:
        lock = CaseLock(pool, "dependency-workspace-allocation")
        try:
            lock.__enter__()
            break
        except EvaluationError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.05)
    try:
        yield
    finally:
        lock.__exit__(None, None, None)


def _host_identity(task: Mapping[str, Any]) -> dict[str, Any]:
    names = ("node.exe", "npm.cmd") if task["toolchain"]["kind"] == "node" else ()
    paths = {name: Path(shutil.which(name) or name).resolve() for name in names}
    if not names:
        paths["python"] = Path(sys.executable).resolve()
    identities = {}
    for name, path in paths.items():
        result = run_capture([str(path), "--version"], timeout=60)
        identities[name] = {
            "path": str(path), "sha256": sha256_file(path),
            "version": (result.stdout + result.stderr).decode("utf-8", errors="replace").strip(),
        }
    return identities


def _metadata_path(workspace: Path) -> Path | None:
    # Recognize only this exact layout, not a marker inside arbitrary projects.
    path = workspace.absolute()
    if (path.name != "workspace" or path.parent.parent.parent.name != POOL_NAME
            or not path.parent.name.startswith("e")):
        return None
    metadata = path.parent / "environment.json"
    if not metadata.is_file():
        return None
    value = read_json(metadata)
    if value.get("schema") != SCHEMA or value.get("workspace") != str(workspace.resolve()):
        raise EvaluationError("dependency workspace ownership metadata does not match")
    return metadata


def create_workspace(
    state_root: Path, work_root: Path, corpus: Mapping[str, Any], task_id: str,
    relative_name: str, *, reuse: bool = True,
) -> Path:
    if not reuse:
        return cold_workspace(state_root, work_root, corpus, task_id, relative_name)
    ensure_disjoint_roots(state_root, work_root)
    task = require_task(corpus, task_id)
    verify_upstream_source(state_root, corpus, task_id)
    recipe = {"schema": SCHEMA, "task": dict(task), "host": _host_identity(task)}
    key = sha256_bytes(canonical_bytes(recipe))
    pool = require_within(work_root, work_root / POOL_NAME)
    group = pool / key[:24]
    group.mkdir(parents=True, exist_ok=True)
    fresh = False
    with _pool_lock(pool):
        entries = sorted(group.glob("e*/environment.json"))
        selected = None
        for path in entries:
            try:
                value = read_json(path)
            except (OSError, ValueError, EvaluationError):
                continue  # Unknown or interrupted metadata is not ours to erase.
            if (value.get("schema") == SCHEMA and value.get("recipe_sha256") == key
                    and value.get("lease") is None
                    and Path(value.get("workspace", "")).resolve() == (path.parent / "workspace").resolve()
                    and Path(value["workspace"]).is_dir()):
                selected = (path, value)
                break
        if selected is None:
            number = 1
            while (group / f"e{number}").exists():
                number += 1
            entry = group / f"e{number}"
            entry.mkdir()
            workspace = require_within(work_root, entry / "workspace")
            value = {"schema": SCHEMA, "recipe_sha256": key, "recipe": recipe,
                     "workspace": str(workspace), "ready": False}
            selected = (entry / "environment.json", value)
            fresh = True
        metadata, value = selected
        workspace = require_within(work_root, Path(value["workspace"]))
        # A lease remains occupied after a crash; recovery owns that workspace.
        value["lease"] = {"owner": relative_name, "pid": os.getpid(), "created_at": utc_now()}
        write_json_atomic(metadata, value)
    try:
        if fresh:
            cold_workspace(state_root, work_root, corpus, task_id,
                           workspace.relative_to(work_root.resolve()).as_posix())
            value["git_controls"] = {
                relative: (workspace / ".git" / relative).read_text(encoding="utf-8")
                for relative in ("config", "info/exclude")
                if (workspace / ".git" / relative).is_file()
            }
            write_json_atomic(metadata, value)
        return workspace
    except BaseException:
        release_workspace(work_root, workspace, owner=relative_name)
        raise


def release_workspace(work_root: Path, workspace: Path, *, owner: str | None = None) -> bool:
    """Return a registered lease; True also protects a later user's lease.

    Callers delete legacy one-shot workspaces themselves when this returns False.
    Recovery/cleanup must pass its original owner, so an old receipt can never
    release or delete a workspace that has since been leased to another job.
    """
    metadata = _metadata_path(workspace)
    if metadata is None:
        return False
    require_within(work_root, workspace)
    pool = metadata.parent.parent.parent
    with _pool_lock(pool):
        value = read_json(metadata)
        lease = value.get("lease")
        if not lease or owner is None or lease.get("owner") != owner:
            return True
    # Do not leave a previous candidate's solution or hidden test patch in idle
    # pool checkouts. Artifact capture remains the caller's responsibility, just
    # as it was before deleting its one-shot workspace.
    if value.get("ready"):
        _restore_checkout(workspace, value)
    with _pool_lock(pool):
        current = read_json(metadata)
        if current.get("lease") == lease:
            current["lease"] = None
            current["released_at"] = utc_now()
            write_json_atomic(metadata, current)
    return True


def owns_workspace(workspace: Path, owner: str) -> bool:
    metadata = _metadata_path(workspace)
    if metadata is None:
        return True  # Legacy workspaces retain their existing cleanup contract.
    lease = read_json(metadata).get("lease") or {}
    return lease.get("owner") == owner


def _relative(value: str) -> Path:
    path = Path(value)
    if (not value or path.drive or path.anchor or ".." in path.parts
            or path.parts[0].casefold() == ".git"):
        raise EvaluationError("invalid cached dependency path")
    return path


def _scan(workspace: Path, roots: list[str]) -> dict[str, dict[str, Any]]:
    records = {}
    pending: list[tuple[str, Path]] = []

    def digest(item: tuple[str, Path]) -> tuple[str, str]:
        relative, path = item
        return relative, sha256_file(path)

    def flush() -> None:
        for relative, fingerprint in executor.map(digest, pending):
            records[relative]["sha256"] = fingerprint
        pending.clear()

    def visit(path: Path, info: os.stat_result | None = None) -> None:
        info = path.lstat() if info is None else info
        relative = path.relative_to(workspace).as_posix()
        if info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            records[relative] = {"kind": "link", "target": os.readlink(path)}
        elif stat.S_ISDIR(info.st_mode):
            records[relative] = {"kind": "directory"}
            with os.scandir(path) as children:
                for item in children:
                    visit(Path(item.path), item.stat(follow_symlinks=False))
        elif stat.S_ISREG(info.st_mode):
            # Windows DirEntry metadata omits the executable bits which lstat
            # derives for these suffixes. Keep the established representation.
            if path.suffix.casefold() in {".exe", ".cmd", ".bat", ".com"}:
                info = path.lstat()
            records[relative] = {"kind": "file", "bytes": info.st_size,
                                 "mode": info.st_mode}
            pending.append((relative, path))
            if len(pending) >= 64:
                flush()
        else:
            raise EvaluationError("unsupported cached dependency file type")

    # Four readers overlap NTFS small-file latency. Bound the batch so a large
    # dependency tree does not create one Future or buffer per installed file.
    with ThreadPoolExecutor(max_workers=4) as executor:
        for relative in roots:
            path = workspace / _relative(relative)
            if path.exists() or path.is_symlink():
                visit(path)
        flush()
    return records


def _remove(workspace: Path, relative: str) -> None:
    # Check the lexical parent before inspecting/removing a reparse point. Never
    # resolve a link and recursively delete its target.
    path = workspace / _relative(relative)
    require_within(workspace, path.parent) if path.parent != workspace else None
    if not path.exists() and not path.is_symlink():
        return
    info = path.lstat()
    if info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        path.rmdir() if stat.S_ISDIR(info.st_mode) else path.unlink()
    elif path.is_dir():
        remove_managed_tree(workspace, path)
    else:
        path.unlink()


def _setup_roots(workspace: Path) -> list[str]:
    # No --exclude-standard: ignored installed dependencies are setup outputs too.
    output = git_output(workspace, "ls-files", "--others", "--directory", "--no-empty-directory", "-z")
    return sorted({str(_relative(item.rstrip("/"))).replace("\\", "/")
                   for item in output.split("\0") if item})


def _restore_checkout(workspace: Path, value: Mapping[str, Any]) -> None:
    git_directory = workspace / ".git"
    if git_directory.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise EvaluationError("dependency workspace Git directory is a reparse point")
    for relative, text in value.get("git_controls", {}).items():
        if relative not in ("config", "info/exclude"):
            raise EvaluationError("unknown dependency workspace Git control")
        target = git_directory / relative
        require_within(git_directory, target)
        if target.is_symlink():
            target.unlink()
        target.write_text(text, encoding="utf-8", newline="\n")
    git_output(workspace, "reset", "--hard", str(value["recipe"]["task"]["upstream_base_commit"]))
    clean = ["clean", "-ffdx"]
    for relative in value.get("roots", []):
        clean.extend(["-e", f"/{_relative(relative).as_posix()}"])
    git_output(workspace, *clean)


def reuse_dependencies(
    task: Mapping[str, Any], workspace: Path, artifact_root: Path,
    identify: Callable[[], tuple[dict[str, Any], dict[str, str]]],
) -> tuple[dict[str, Any], dict[str, str]] | None:
    metadata = _metadata_path(workspace)
    if metadata is None:
        return None
    started = time.monotonic()
    value = read_json(metadata)
    lease = value.get("lease") or {}
    if lease.get("pid") != os.getpid():
        raise EvaluationError("dependency workspace is not leased by this process")
    # Source and setup outputs are distinct: reset only this managed checkout.
    _restore_checkout(workspace, value)
    roots = value.get("roots", [])
    reason = "not-prepared"
    if value.get("ready"):
        baseline = None
        try:
            candidate = read_json(metadata.parent / "dependency-files.json")
            if (isinstance(candidate, dict) and sha256_bytes(canonical_bytes(candidate))
                    == value.get("dependency_files_sha256")):
                baseline = candidate
        except (OSError, ValueError, EvaluationError):
            pass
        observed = _scan(workspace, roots) if baseline is not None else {}
        changed = [name for name, item in (baseline or {}).items() if observed.get(name) != item]
        if baseline is None:
            reason = "dependency-baseline-unavailable"
        elif not changed:
            # Tools may create disposable caches inside node_modules/venv. Remove
            # additions before reuse; original installed files must still match.
            extras = set(observed) - set(baseline)
            for name in sorted(extras, key=lambda name: len(Path(name).parts)):
                if not any(parent.as_posix() in extras for parent in Path(name).parents if str(parent) != "."):
                    _remove(workspace, name)
            try:
                identity, values = identify()
                if identity == value["dependency_identity"]:
                    write_json_atomic(artifact_root / "dependency-reuse.json", {
                        "schema": SCHEMA, "reused": True, "workspace": str(workspace),
                        "environment": str(metadata), "setup_source": value["setup_source"],
                        "dependency_identity": identity, "checked_files": len(baseline),
                        "discarded_runtime_additions": len(extras),
                        "seconds": round(time.monotonic() - started, 6),
                    })
                    write_json_atomic(artifact_root / "setup-progress.json", {
                        "stage": "completed", "reused": True})
                    return identity, values
                reason = "dependency-identity-changed"
            except EvaluationError:
                reason = "dependency-inventory-unavailable"
        else:
            reason = "installed-files-changed"
        # Keep the change diagnosis with this attempt, never in historical results.
        write_json_atomic(artifact_root / "dependency-cache-miss.json", {
            "reason": reason, "changed_paths": changed, "setup_source": value.get("setup_source")})
    for relative in roots:
        _remove(workspace, relative)
    value["ready"] = False
    write_json_atomic(metadata, value)
    write_json_atomic(artifact_root / "dependency-reuse.json", {
        "schema": SCHEMA, "reused": False, "reason": reason, "workspace": str(workspace),
        "environment": str(metadata), "seconds": round(time.monotonic() - started, 6)})
    return None


def remember_dependencies(workspace: Path, artifact_root: Path, identity: Mapping[str, Any]) -> None:
    metadata = _metadata_path(workspace)
    if metadata is None:
        return
    value = read_json(metadata)
    roots = _setup_roots(workspace)
    records = _scan(workspace, roots)
    write_json_atomic(metadata.parent / "dependency-files.json", records)
    value.update(ready=True, roots=roots, dependency_identity=dict(identity),
                 dependency_files_sha256=sha256_bytes(canonical_bytes(records)),
                 setup_source=str(artifact_root.resolve()), prepared_at=utc_now(),
                 prepared_file_count=sum(item["kind"] == "file" for item in records.values()),
                 prepared_bytes=sum(item.get("bytes", 0) for item in records.values()))
    write_json_atomic(metadata, value)


def cache_status(work_root: Path) -> dict[str, Any]:
    pool = work_root.resolve() / POOL_NAME
    entries = []
    for path in sorted(pool.glob("*/e*/environment.json")):
        try:
            value = read_json(path)
        except (OSError, ValueError, EvaluationError):
            entries.append({"environment": f"{path.parent.parent.name}/{path.parent.name}",
                            "ready": False, "leased": None, "error": "metadata-unavailable"})
            continue
        lease = value.get("lease")
        entries.append({"environment": f"{path.parent.parent.name}/{path.parent.name}",
                        "task": value.get("recipe", {}).get("task", {}).get("id"),
                        "ready": value.get("ready", False), "leased": lease is not None,
                        "owner_alive": CaseLock._pid_is_running(int(lease["pid"])) if lease else None,
                        "prepared_file_count": value.get("prepared_file_count"),
                        "prepared_bytes": value.get("prepared_bytes"),
                        "workspace": value.get("workspace"), "setup_source": value.get("setup_source")})
    return {"schema": SCHEMA, "work_root": str(work_root.resolve()), "environments": entries}
