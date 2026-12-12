from __future__ import annotations

import os
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

EVALUATION_ROOT = Path(__file__).resolve().parents[1]
if str(EVALUATION_ROOT) not in sys.path:
    sys.path.insert(0, str(EVALUATION_ROOT))

import dependency_workspace as cache
import evaluation_core as core
import windows_verifier as verifier
from evo.swe_adapter import cleanup_job


class DependencyWorkspaceTests(unittest.TestCase):
    """Real local Git/filesystem lifecycle; synthetic setup, no network or model."""

    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.state, self.work = self.root / "state", self.root / "work"
        self.source = self.root / "source"
        self.source.mkdir()
        (self.source / "source.js").write_text("original\n", encoding="utf-8")
        (self.source / "package.json").write_text('{"name":"synthetic","version":"1.0.0"}\n', encoding="utf-8")
        core.run_capture(["git", "init", str(self.source)])
        core.git_output(self.source, "add", ".")
        core.git_output(self.source, "-c", "user.name=AgentBase synthetic test",
                        "-c", "user.email=synthetic@example.invalid", "commit", "-m", "fixture")
        self.task = {"id": "synthetic-cache", "upstream_base_commit": core.git_output(self.source, "rev-parse", "HEAD"),
                     "toolchain": {"kind": "node", "package_manager": "npm", "minimum_version": "0.0"},
                     "setup": [{"argv": ["{npm}", "install"], "timeout_seconds": 10}],
                     "setup_cleanup": {"restore_tracked": [], "remove_untracked": []}}
        self.corpus = {"tasks": [self.task]}
        self.installs = []
        self.cold = self.enterContext(patch.object(cache, "cold_workspace", side_effect=self.clone))
        self.enterContext(patch.object(cache, "verify_upstream_source"))
        self.host = self.enterContext(patch.object(cache, "_host_identity", return_value={"node": "v1"}))
        self.enterContext(patch.object(verifier, "_run_logged", side_effect=self.install))
        self.enterContext(patch.object(verifier, "resolve_task_tools", side_effect=lambda task, ws: {
            "workspace": str(ws), "npm": "npm.cmd", "node": "node.exe"}))
        self.enterContext(patch.object(verifier, "_task_runtime_environment", return_value={}))
        self.enterContext(patch.object(verifier, "dependency_identity", side_effect=self.identify))

    def clone(self, state, work, corpus, task, relative):
        path = core.require_within(work, work / relative)
        path.parent.mkdir(parents=True, exist_ok=True)
        core.run_capture(["git", "clone", "--local", "--no-hardlinks", str(self.source), str(path)])
        with (path / ".git/info/exclude").open("a", encoding="utf-8") as output:
            output.write("\nnode_modules/\n.agentbase/\n")
        return path

    def install(self, argv, *, workspace, environment, log_path, **kwargs):
        self.installs.append(dict(environment))
        modules = workspace / "node_modules"
        modules.mkdir(exist_ok=True)
        (modules / "lib.js").write_text("installed\n", encoding="utf-8")
        (modules / ".package-lock.json").write_text('{"lockfileVersion":3}\n', encoding="utf-8")
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("synthetic installation\n", encoding="utf-8")
        return {"exit_code": 0}

    def identify(self, task, workspace, values):
        return {"identity_sha256": core.sha256_file(workspace / "node_modules/lib.js")}

    def acquire(self, owner):
        return cache.create_workspace(self.state, self.work, self.corpus, self.task["id"], owner)

    def prepare(self, workspace, label):
        artifact = self.root / "artifacts" / label
        result = verifier.prepare_dependencies(self.task, workspace, artifact, {})
        return result, artifact

    def test_warm_reuse_skips_setup_and_clone_preserves_file_identity_and_old_evidence(self):
        workspace = self.acquire("first")
        first, evidence = self.prepare(workspace, "first")
        log = evidence / "setup-logs/00.log"
        original_log = log.read_bytes()
        inode = (workspace / "node_modules/lib.js").stat().st_ino
        (workspace / "source.js").write_text("candidate change\n", encoding="utf-8")
        (workspace / "hidden-test.js").write_text("prior hidden test\n", encoding="utf-8")
        (workspace / "node_modules/.vite").mkdir()
        (workspace / "node_modules/.vite/cache.json").write_text("temporary", encoding="utf-8")
        self.assertTrue(cache.release_workspace(self.work, workspace, owner="first"))
        self.assertEqual((workspace / "source.js").read_text(encoding="utf-8"), "original\n")
        self.assertFalse((workspace / "hidden-test.js").exists())
        same = self.acquire("second")
        second, current = self.prepare(same, "second")
        self.assertEqual(same, workspace)
        self.assertEqual(first, second)
        self.assertEqual(self.cold.call_count, 1)
        self.assertEqual(len(self.installs), 1)
        self.assertEqual((same / "node_modules/lib.js").stat().st_ino, inode)
        self.assertEqual((same / "source.js").read_text(encoding="utf-8"), "original\n")
        self.assertFalse((same / "hidden-test.js").exists())
        self.assertFalse((same / "node_modules/.vite").exists())
        self.assertEqual(log.read_bytes(), original_log)
        self.assertFalse((current / "setup-logs").exists())
        receipt = core.read_json(current / "dependency-reuse.json")
        self.assertTrue(receipt["reused"])
        self.assertEqual(receipt["setup_source"], str(evidence.resolve()))

    def test_concurrent_leases_use_independent_workspaces(self):
        with ThreadPoolExecutor(max_workers=2) as executor:
            workspaces = list(executor.map(self.acquire, ["parallel-a", "parallel-b"]))
        self.assertNotEqual(*workspaces)
        self.prepare(workspaces[0], "parallel-a")
        self.prepare(workspaces[1], "parallel-b")
        (workspaces[0] / "node_modules/lib.js").write_text("first only", encoding="utf-8")
        self.assertEqual((workspaces[1] / "node_modules/lib.js").read_text(encoding="utf-8"), "installed\n")
        self.assertEqual(len(self.installs), 2)

    def test_old_cleanup_cannot_release_or_remove_a_new_lease(self):
        old_owner = "evo/old/s1/j1/candidate"
        workspace = self.acquire(old_owner)
        self.prepare(workspace, "old")
        cache.release_workspace(self.work, workspace, owner=old_owner)
        self.assertEqual(self.acquire("new-owner"), workspace)
        cache.release_workspace(self.work, workspace, owner=old_owner)
        self.assertTrue(cache.owns_workspace(workspace, "new-owner"))
        attempt = self.root / "old-attempt"
        attempt.mkdir()
        core.write_json_atomic(attempt / "swe-state.json", {"workspace": str(workspace), "study": 1, "job": 1})
        result = cleanup_job({"swe": {"work_root": str(self.work), "owner_namespace": "old"}}, attempt)
        self.assertFalse(result["removed"])
        self.assertTrue(cache.owns_workspace(workspace, "new-owner"))
        self.assertTrue((workspace / "node_modules/lib.js").is_file())

    def test_changed_installed_file_rebuilds_even_if_size_and_mtime_are_unchanged(self):
        workspace = self.acquire("first")
        self.prepare(workspace, "first")
        path = workspace / "node_modules/lib.js"
        before = path.stat()
        path.write_text("corrupted\n", encoding="utf-8")
        os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns))
        cache.release_workspace(self.work, workspace, owner="first")
        self.acquire("second")
        _, current = self.prepare(workspace, "second")
        self.assertEqual(len(self.installs), 2)
        self.assertEqual(path.read_text(encoding="utf-8"), "installed\n")
        self.assertEqual(core.read_json(current / "dependency-reuse.json")["reason"], "installed-files-changed")

    def test_missing_installed_file_rebuilds(self):
        workspace = self.acquire("first")
        self.prepare(workspace, "first")
        (workspace / "node_modules/lib.js").unlink()
        cache.release_workspace(self.work, workspace, owner="first")
        self.acquire("second")
        self.prepare(workspace, "second")
        self.assertEqual(len(self.installs), 2)

    def test_missing_cache_baseline_rebuilds_instead_of_blocking_execution(self):
        workspace = self.acquire("first")
        self.prepare(workspace, "first")
        (workspace.parent / "dependency-files.json").unlink()
        cache.release_workspace(self.work, workspace, owner="first")
        self.acquire("second")
        _, current = self.prepare(workspace, "second")
        self.assertEqual(len(self.installs), 2)
        self.assertEqual(core.read_json(current / "dependency-reuse.json")["reason"], "dependency-baseline-unavailable")

    def test_setup_or_host_change_selects_a_new_environment(self):
        first = self.acquire("first")
        self.prepare(first, "first")
        cache.release_workspace(self.work, first, owner="first")
        self.host.return_value = {"node": "v2"}
        second = self.acquire("second")
        self.assertNotEqual(first, second)
        self.task["setup"][0]["argv"].append("--changed")
        third = self.acquire("third")
        self.assertNotEqual(second, third)
        self.assertTrue((first / "node_modules/lib.js").exists())

    def test_python_venv_keeps_its_path_and_skips_venv_and_pip_on_reuse(self):
        self.task["toolchain"] = {"kind": "python", "minimum_version": "3.11"}
        self.task["setup"] = [{"argv": ["{python}", "-m", "pip", "install", "synthetic"],
                               "timeout_seconds": 10}]
        wheel = self.root / "synthetic.whl"
        wheel.write_bytes(b"synthetic bootstrap")
        calls = []

        def install(argv, *, workspace, log_path, **kwargs):
            calls.append(argv)
            runtime = workspace / ".agentbase-venv/Scripts/python.exe"
            runtime.parent.mkdir(parents=True, exist_ok=True)
            runtime.write_text(str(workspace), encoding="utf-8")
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text("synthetic Python setup\n", encoding="utf-8")

        def tools(task, workspace):
            return {"python": str(workspace / ".agentbase-venv/Scripts/python.exe"),
                    "workspace": str(workspace)}

        with (patch.object(verifier, "_run_logged", side_effect=install),
              patch.object(verifier, "resolve_task_tools", side_effect=tools),
              patch.object(verifier, "PYTHON_PROXY_BOOTSTRAP_WHEEL", wheel),
              patch.object(verifier, "PYTHON_PROXY_BOOTSTRAP_SHA256", core.sha256_file(wheel)),
              patch.object(verifier, "dependency_identity", return_value={"identity_sha256": "synthetic-python"})):
            workspace = self.acquire("python-first")
            first, _ = self.prepare(workspace, "python-first")
            runtime = Path(first[1]["python"])
            file_id = runtime.stat().st_ino
            cache.release_workspace(self.work, workspace, owner="python-first")
            self.assertEqual(self.acquire("python-second"), workspace)
            second, _ = self.prepare(workspace, "python-second")
        self.assertEqual(len(calls), 3)
        self.assertEqual(first, second)
        self.assertEqual(runtime.stat().st_ino, file_id)
        self.assertEqual(runtime.read_text(encoding="utf-8"), str(workspace))

    def test_removing_runtime_junction_does_not_remove_its_external_target(self):
        workspace = self.acquire("first")
        self.prepare(workspace, "first")
        external = self.root / "external"
        external.mkdir()
        marker = external / "keep.txt"
        marker.write_text("preserve", encoding="utf-8")
        link = workspace / "node_modules/runtime-link"
        core.run_capture(["cmd.exe", "/c", "mklink", "/J", str(link), str(external)])
        cache.release_workspace(self.work, workspace, owner="first")
        self.acquire("second")
        _, evidence = self.prepare(workspace, "second")
        self.assertTrue(core.read_json(evidence / "dependency-reuse.json")["reused"])
        self.assertFalse(link.exists())
        self.assertEqual(marker.read_text(encoding="utf-8"), "preserve")

    def test_setup_junction_is_reused_without_relocation(self):
        ordinary_install = self.install

        def install(*args, **kwargs):
            result = ordinary_install(*args, **kwargs)
            workspace = kwargs["workspace"]
            target = workspace / "node_modules/target"
            target.mkdir()
            (target / "value.js").write_text("stable", encoding="utf-8")
            core.run_capture(["cmd.exe", "/c", "mklink", "/J", str(workspace / "node_modules/linked"), str(target)])
            return result

        with patch.object(verifier, "_run_logged", side_effect=install):
            workspace = self.acquire("first")
            self.prepare(workspace, "first")
            target_before = os.readlink(workspace / "node_modules/linked")
            cache.release_workspace(self.work, workspace, owner="first")
            self.acquire("second")
            _, evidence = self.prepare(workspace, "second")
        self.assertEqual(len(self.installs), 1)
        self.assertTrue(core.read_json(evidence / "dependency-reuse.json")["reused"])
        self.assertEqual(os.readlink(workspace / "node_modules/linked"), target_before)

    def test_retained_workspace_uses_original_one_shot_contract(self):
        workspace = cache.create_workspace(self.state, self.work, self.corpus,
                                           self.task["id"], "retained", reuse=False)
        self.assertEqual(workspace, self.work / "retained")
        self.assertFalse(cache.release_workspace(self.work, workspace, owner="retained"))

    def test_npm_defaults_reach_setup_and_explicit_command_settings_win(self):
        self.task["setup"][0]["env"] = {"NPM_CONFIG_AUDIT": "true"}
        workspace = self.acquire("first")
        self.prepare(workspace, "first")
        environment = self.installs[0]
        self.assertEqual(environment["NPM_CONFIG_AUDIT"], "true")
        self.assertNotIn("npm_config_audit", environment)
        self.assertEqual(environment["npm_config_fund"], "false")
        self.assertEqual(environment["npm_config_prefer_offline"], "true")

    def test_status_is_read_only_and_does_not_prepare_dependencies(self):
        workspace = self.acquire("pending")
        status = cache.cache_status(self.work)
        self.assertEqual(len(self.installs), 0)
        self.assertEqual(len(status["environments"]), 1)
        self.assertTrue(status["environments"][0]["leased"])
        self.assertFalse(status["environments"][0]["ready"])
        self.assertTrue(workspace.is_dir())

    def test_scandir_fingerprints_preserve_native_file_modes(self):
        workspace = self.acquire("modes")
        modules = workspace / "node_modules"
        modules.mkdir()
        for suffix in (".exe", ".CMD", ".bat", ".com", ".ps1", ".py", ".dll", ".js"):
            (modules / f"file{suffix}").write_bytes(b"synthetic")
        fingerprints = cache._scan(workspace, ["node_modules"])
        for path in modules.iterdir():
            self.assertEqual(fingerprints[path.relative_to(workspace).as_posix()]["mode"], path.lstat().st_mode)


if __name__ == "__main__":
    unittest.main()
