use std::{
    collections::BTreeSet,
    env,
    fmt::Write as _,
    fs,
    path::Path,
    process::{Command, Stdio},
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use srcq_core::codec::parse_yaml_documents;

fn yaml(bytes: &[u8]) -> Value {
    parse_yaml_documents(bytes).expect("safe YAML")[0].clone()
}

fn srcq(cwd: &Path, local_app_data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_srcq"));
    command
        .current_dir(cwd)
        .env("LOCALAPPDATA", local_app_data)
        .env("USERPROFILE", local_app_data);
    command
}

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("fixture");
    fs::create_dir_all(directory.path().join("src/nested")).expect("nested");
    fs::write(
        directory.path().join("src/a.ts"),
        "alpha one\nalpha two\nbeta\n",
    )
    .expect("a.ts");
    fs::write(directory.path().join("src/nested/b.ts"), "alpha nested\n").expect("b.ts");
    fs::write(directory.path().join("-dash.txt"), "-needle\n").expect("dash");
    directory
}

#[test]
fn default_model_output_contains_only_requested_evidence() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");

    let rg = srcq(directory.path(), local.path())
        .args(["rg", "-n", "-F", "beta", "src/a.ts"])
        .output()
        .expect("model rg");
    assert!(rg.status.success());
    let rg = String::from_utf8(rg.stdout).expect("UTF-8 rg model output");
    assert_eq!(rg, "src/a.ts:3:beta\n");
    assert!(!rg.contains("_sgy"));
    assert!(!rg.contains("schema"));

    let fd = srcq(directory.path(), local.path())
        .args(["fd", "--type", "f", ".", "src"])
        .output()
        .expect("model fd");
    assert!(fd.status.success());
    let fd = String::from_utf8(fd.stdout).expect("UTF-8 fd model output");
    assert!(fd.contains("a.ts"));
    assert!(!fd.contains("|file"));
    assert!(!fd.contains("root_aliases"));

    let scc = srcq(directory.path(), local.path())
        .args(["scc", "src"])
        .output()
        .expect("model scc");
    assert!(
        scc.status.success(),
        "{}",
        String::from_utf8_lossy(&scc.stderr)
    );
    let scc = String::from_utf8(scc.stdout).expect("UTF-8 scc model output");
    assert!(scc.contains("TypeScript files=2"));
    assert!(!scc.contains("COCOMO"));
    assert!(!scc.contains("estimatedCost"));

    let none = srcq(directory.path(), local.path())
        .args(["rg", "-F", "absent", "."])
        .output()
        .expect("model no match");
    assert_eq!(none.status.code(), Some(1));
    assert!(none.stdout.is_empty());
}

#[test]
fn real_scc_json2_files_lossless_and_explicit_text_formats_keep_their_contracts() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let files = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--output",
            "machine",
            "--view",
            "files",
            "--",
            "--by-file",
            "--format",
            "json2",
            "src",
        ])
        .output()
        .expect("real scc json2 files");
    assert!(
        files.status.success(),
        "{}",
        String::from_utf8_lossy(&files.stderr)
    );
    let files = yaml(&files.stdout);
    assert_eq!(files["files"].as_array().expect("scc files").len(), 2);
    assert!(files["files"]
        .as_array()
        .expect("scc files")
        .iter()
        .all(|record| record["path"]
            .as_str()
            .is_some_and(|path| path.contains("src/"))));
    assert!(files.get("estimatedCost").is_none());

    let lossless = srcq(directory.path(), local.path())
        .args([
            "query", "scc", "exec", "--view", "lossless", "--", "--format", "json2", "src",
        ])
        .output()
        .expect("real scc lossless");
    assert!(lossless.status.success());
    let lossless = yaml(&lossless.stdout);
    assert!(lossless["native"]["estimatedCost"].is_number());

    let csv = srcq(directory.path(), local.path())
        .args([
            "query", "scc", "exec", "--output", "machine", "--limit", "2", "--", "--format", "csv",
            "src",
        ])
        .output()
        .expect("real scc csv");
    assert!(csv.status.success());
    let csv = yaml(&csv.stdout);
    assert_eq!(csv["_sgy"]["schema"], "sgy.query.bounded-text/v2");
    let csv_lines = csv["lines"].as_array().expect("bounded CSV lines");
    assert!(csv_lines.len() <= 2);
    assert_eq!(
        csv["_sgy"]["total_lines"].as_u64(),
        Some(csv_lines.len() as u64)
    );
    assert_eq!(csv["_sgy"]["complete"]["display"], true);
}

#[test]
fn real_scc_empty_directory_is_a_complete_zero_summary() {
    let directory = fixture();
    let empty = directory.path().join("empty");
    fs::create_dir(&empty).expect("empty directory");
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args(["scc", "empty"])
        .output()
        .expect("empty scc directory");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("empty model output"),
        "total languages=0 files=0 lines=0 code=0 comments=0 blanks=0 complexity=0 bytes=0\n"
    );
}

#[test]
fn direct_backend_tokens_never_enter_the_wrapper_control_namespace() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    fs::write(directory.path().join("src/native.txt"), "exec\n--view\n")
        .expect("native token fixture");

    for pattern in ["exec", "--view"] {
        let output = srcq(directory.path(), local.path())
            .args(["rg", "-n", "-F", "-e", pattern, "src/native.txt"])
            .output()
            .expect("direct native token query");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains(pattern));
    }

    let help = srcq(directory.path(), local.path())
        .args(["rg", "--help"])
        .output()
        .expect("native rg help");
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).expect("UTF-8 native help");
    assert!(help.contains("ripgrep"));
    assert!(!help.contains("Explicit query controls"));
}

#[test]
fn powershell_preserves_regex_arguments_for_direct_rg() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    fs::write(
        directory.path().join("src/regex.txt"),
        "{\"model\":\"gpt-5.6-sol\",\"reasoning_effort\":\"high\"}\nmodel 123\n-foo\n",
    )
    .expect("regex fixture");

    let srcq_directory = Path::new(env!("CARGO_BIN_EXE_srcq"))
        .parent()
        .expect("srcq binary directory");
    let inherited_path = env::var_os("PATH").unwrap_or_default();
    let command_path = env::join_paths(
        std::iter::once(srcq_directory.to_path_buf()).chain(env::split_paths(&inherited_path)),
    )
    .expect("PowerShell PATH");
    let script = r#"
$Pattern = '"model"|reasoning_effort|reasoningEffort|"effort"'
$RgArgs = @('rg', '-n', '-e', $Pattern, '--', 'src/regex.txt')
& srcq.exe @RgArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$Pattern = 'model(?=\s+\d)'
$RgArgs = @('rg', '-n', '-P', '-e', $Pattern, '--', 'src/regex.txt')
& srcq.exe @RgArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$Pattern = '-foo'
$RgArgs = @('rg', '-n', '-e', $Pattern, '--', 'src/regex.txt')
& srcq.exe @RgArgs
exit $LASTEXITCODE
"#;
    let output = Command::new("pwsh.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .current_dir(directory.path())
        .env("PATH", command_path)
        .env("LOCALAPPDATA", local.path())
        .env("USERPROFILE", local.path())
        .output()
        .expect("PowerShell direct rg query");
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("UTF-8 PowerShell rg output"),
        "src/regex.txt:1:{\"model\":\"gpt-5.6-sol\",\"reasoning_effort\":\"high\"}\n\
src/regex.txt:2:model 123\n\
src/regex.txt:3:-foo\n"
    );
}

#[test]
fn direct_queries_choose_compact_path_trees_after_observing_results() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    for path in [
        "shared/very/long/a/one.rs",
        "shared/very/long/a/two.rs",
        "shared/very/long/b/three.rs",
        "shared/very/long/b/four.rs",
    ] {
        let path = directory.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("tree parent");
        fs::write(path, "needle\n").expect("tree source");
    }
    let output = srcq(directory.path(), local.path())
        .args([
            "rg",
            "--vimgrep",
            "--sort",
            "path",
            "-F",
            "needle",
            "shared",
        ])
        .output()
        .expect("direct tree query");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let model = String::from_utf8(output.stdout).expect("UTF-8 model output");
    assert_eq!(model.matches("shared/very/long/").count(), 1);
    assert!(model.contains("a/"));
    assert!(model.contains("one.rs"));
    assert!(model.contains("  1:1:needle"));
    assert!(!model.contains("shared/very/long/a/two.rs:"));
}

#[test]
fn direct_queries_close_bounded_single_file_evidence_but_explicit_budgets_stay_exact() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let mut body = (0..120)
        .map(|index| format!("needle function body {index:03}"))
        .collect::<Vec<_>>();
    body[60] = format!("needle {}", "x".repeat(400));
    fs::write(
        directory.path().join("src/large.ts"),
        format!("{}\n", body.join("\n")),
    )
    .expect("large single file");

    let direct = srcq(directory.path(), local.path())
        .args(["rg", "-n", "-F", "needle", "src/large.ts"])
        .output()
        .expect("direct bounded closure");
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let direct = String::from_utf8(direct.stdout).expect("UTF-8 direct output");
    assert!(direct.contains("120:needle function body 119"));
    assert!(!direct.contains("@more"));
    assert!(!direct.contains("@cut"));

    let explicit = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--",
            "-n",
            "-F",
            "needle",
            "src/large.ts",
        ])
        .output()
        .expect("explicit default budget");
    assert!(explicit.status.success());
    assert!(String::from_utf8_lossy(&explicit.stdout).contains("@more"));
}

#[test]
fn direct_fd_closes_a_compact_tree_past_the_initial_item_limit() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    for index in 0..120 {
        let path = directory
            .path()
            .join(format!("compact/shared/branch-{index:03}/leaf.rs"));
        fs::create_dir_all(path.parent().expect("parent")).expect("tree parent");
        fs::write(path, "leaf\n").expect("tree leaf");
    }
    let output = srcq(directory.path(), local.path())
        .args(["fd", "--type", "f", ".", "compact"])
        .output()
        .expect("compact fd tree");
    assert!(output.status.success());
    let model = String::from_utf8(output.stdout).expect("UTF-8 fd model output");
    assert!(model.contains("branch-119/leaf.rs"));
    assert!(!model.contains("@more"));
}

#[test]
fn direct_rg_keeps_broad_multi_file_results_bounded() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    for index in 0..120 {
        let path = directory
            .path()
            .join(format!("broad/deep/path-{index:03}/source.rs"));
        fs::create_dir_all(path.parent().expect("parent")).expect("broad parent");
        fs::write(path, format!("needle {}\n", "x".repeat(100))).expect("broad source");
    }
    let output = srcq(directory.path(), local.path())
        .args(["rg", "-n", "-F", "needle", "broad"])
        .output()
        .expect("bounded broad query");
    assert!(output.status.success());
    let model = String::from_utf8(output.stdout).expect("UTF-8 broad model output");
    assert!(model.contains("@more"));
    assert!(model.len() < 16_000);
}

#[test]
fn internal_model_budget_pages_complete_evidence_units_with_exact_cursor() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    for index in 0..20 {
        let path = directory
            .path()
            .join(format!("budget/long/shared/path/file-{index:02}.rs"));
        fs::create_dir_all(path.parent().expect("parent")).expect("budget parent");
        fs::write(path, format!("needle {index}\n")).expect("budget source");
    }
    let first = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--model-token-budget",
            "32",
            "--",
            "--vimgrep",
            "--sort",
            "path",
            "-F",
            "needle",
            "budget",
        ])
        .output()
        .expect("budgeted first page");
    assert!(first.status.success());
    let first = String::from_utf8(first.stdout).expect("UTF-8 first page");
    let next = first
        .lines()
        .find_map(|line| line.strip_prefix("@next "))
        .expect("continuation command");
    let handle = next
        .strip_prefix("srcq more ")
        .expect("short continuation handle");
    assert!(first.contains("@more"));
    assert!(!first
        .lines()
        .any(|line| line.starts_with("@more ") && line.contains("after=")));
    assert!(!first.lines().any(|line| line.trim().is_empty()));

    let second = srcq(directory.path(), local.path())
        .args(["more", handle])
        .output()
        .expect("budgeted continuation");
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(!second.stdout.is_empty());
}

#[test]
fn default_model_continuations_grow_from_80_to_160_to_320_units() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let source = (0..700).fold(String::new(), |mut source, index| {
        writeln!(source, "needle {index}").expect("append adaptive source");
        source
    });
    fs::write(directory.path().join("adaptive.txt"), source).expect("adaptive source");

    let first = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--view",
            "locations",
            "--",
            "--sort",
            "path",
            "-F",
            "needle",
            "adaptive.txt",
        ])
        .output()
        .expect("adaptive first page");
    assert!(first.status.success());
    let first = String::from_utf8(first.stdout).expect("UTF-8 adaptive first page");
    assert!(first.contains("@more shown=80 omitted=620"), "{first}");

    let mut page = first;
    for (shown, omitted) in [(160, 460), (320, 140)] {
        let handle = page
            .lines()
            .find_map(|line| line.strip_prefix("@next srcq more "))
            .expect("adaptive continuation handle");
        let next = srcq(directory.path(), local.path())
            .args(["more", handle])
            .output()
            .expect("adaptive continuation page");
        assert!(next.status.success());
        page = String::from_utf8(next.stdout).expect("UTF-8 adaptive continuation page");
        assert!(
            page.contains(&format!("@more shown={shown} omitted={omitted}")),
            "{page}"
        );
    }
}

#[test]
fn legacy_continuation_records_without_adaptive_fields_keep_fixed_pages() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let source = (0..240).fold(String::new(), |mut source, index| {
        writeln!(source, "needle {index}").expect("append legacy source");
        source
    });
    fs::write(directory.path().join("legacy.txt"), source).expect("legacy source");

    let first = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--view",
            "locations",
            "--",
            "--sort",
            "path",
            "-F",
            "needle",
            "legacy.txt",
        ])
        .output()
        .expect("legacy first page");
    assert!(first.status.success());
    let first = String::from_utf8(first.stdout).expect("UTF-8 legacy first page");
    let handle = first
        .lines()
        .find_map(|line| line.strip_prefix("@next srcq more "))
        .expect("legacy continuation handle");
    assert!(first.contains("@more shown=80 omitted=160"), "{first}");

    let record_path = local
        .path()
        .join("srcq/query-spool-v1/continuations")
        .join(format!("{handle}.json"));
    let mut record: Value =
        serde_json::from_slice(&fs::read(&record_path).expect("continuation record"))
            .expect("continuation JSON");
    let payload = record["payload"]
        .as_object_mut()
        .expect("continuation payload");
    payload.remove("adaptive_limit");
    payload.remove("adaptive_model_token_budget");
    payload.remove("continuation_depth");
    let payload_bytes = serde_json::to_vec(&record["payload"]).expect("legacy payload JSON");
    record["payload_sha256"] = Value::String(format!("{:x}", Sha256::digest(payload_bytes)));
    fs::write(
        &record_path,
        serde_json::to_vec(&record).expect("legacy record JSON"),
    )
    .expect("write legacy continuation record");

    let second = srcq(directory.path(), local.path())
        .args(["more", handle])
        .output()
        .expect("legacy continuation page");
    assert!(second.status.success());
    let second = String::from_utf8(second.stdout).expect("UTF-8 legacy continuation page");
    assert!(second.contains("@more shown=80 omitted=80"), "{second}");
}

#[test]
fn short_model_continuation_restores_exact_argv_without_rescanning_scc() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let engine = env!("CARGO_BIN_EXE_srcq-native-fixture");
    let log = directory.path().join("scc-next-invocations.log");
    let first = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--view",
            "files",
            "--limit",
            "2",
            "--engine",
            engine,
            "--",
            "--by-file",
            "--fixture-scc-files=5",
            "folder with space",
            "money$;pipe|quote\"tick`apostrophe'",
            "",
            "line\nnext",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &log)
        .output()
        .expect("first model page");
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first = String::from_utf8(first.stdout).expect("UTF-8 first page");
    assert!(first.contains("@more shown=2 omitted=3"));
    let next = first
        .lines()
        .find_map(|line| line.strip_prefix("@next "))
        .expect("short continuation command");
    let handle = next
        .strip_prefix("srcq more ")
        .expect("short continuation handle");
    assert!(handle.starts_with('q'));
    assert!(
        handle.len() <= 4,
        "first handles should stay human-copyable"
    );
    let record_path = local
        .path()
        .join("srcq/query-spool-v1/continuations")
        .join(format!("{handle}.json"));
    let record: Value =
        serde_json::from_slice(&fs::read(record_path).expect("continuation record"))
            .expect("continuation JSON");
    assert_eq!(
        record["payload"]["native_argv"],
        serde_json::json!([
            "--by-file",
            "--fixture-scc-files=5",
            "folder with space",
            "money$;pipe|quote\"tick`apostrophe'",
            "",
            "line\nnext"
        ])
    );

    let srcq_directory = Path::new(env!("CARGO_BIN_EXE_srcq"))
        .parent()
        .expect("srcq binary directory");
    let inherited_path = env::var_os("PATH").unwrap_or_default();
    let command_path = env::join_paths(
        std::iter::once(srcq_directory.to_path_buf()).chain(env::split_paths(&inherited_path)),
    )
    .expect("PowerShell PATH");
    let second = Command::new("pwsh.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", next])
        .current_dir(directory.path())
        .env("PATH", command_path)
        .env("LOCALAPPDATA", local.path())
        .env("USERPROFILE", local.path())
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &log)
        .output()
        .expect("execute model continuation command");
    assert!(
        second.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    let second = String::from_utf8(second.stdout).expect("UTF-8 second page");
    assert!(second.contains("file-2.rs"));
    assert!(second.contains("@more shown=2 omitted=1"));
    assert_eq!(
        fs::read_to_string(log)
            .expect("scc invocation log")
            .lines()
            .count(),
        1,
        "continuation must use the persisted snapshot"
    );
}

#[test]
fn concurrent_model_queries_allocate_distinct_short_handles() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let engine = env!("CARGO_BIN_EXE_srcq-native-fixture");
    let mut children = Vec::new();
    for _ in 0..8 {
        children.push(
            srcq(directory.path(), local.path())
                .args([
                    "query",
                    "scc",
                    "exec",
                    "--view",
                    "files",
                    "--limit",
                    "1",
                    "--engine",
                    engine,
                    "--",
                    "--by-file",
                    "--fixture-scc-files=3",
                ])
                .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
                .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("concurrent model query"),
        );
    }
    let mut handles = BTreeSet::new();
    for child in children {
        let output = child.wait_with_output().expect("concurrent output");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let model = String::from_utf8(output.stdout).expect("UTF-8 model output");
        let handle = model
            .lines()
            .find_map(|line| line.strip_prefix("@next srcq more "))
            .expect("short handle");
        assert!(
            handles.insert(handle.to_owned()),
            "duplicate handle {handle}"
        );
    }
    assert_eq!(handles.len(), 8);
}

#[test]
fn unavailable_or_tampered_handles_fail_without_rescanning() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let engine = env!("CARGO_BIN_EXE_srcq-native-fixture");
    let log = directory.path().join("continuation-expiry-invocations.log");
    let missing = srcq(directory.path(), local.path())
        .args(["more", "q999"])
        .output()
        .expect("missing continuation");
    assert_eq!(missing.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("expired or is unavailable"));

    let first = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--view",
            "files",
            "--limit",
            "1",
            "--engine",
            engine,
            "--",
            "--by-file",
            "--fixture-scc-files=3",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &log)
        .output()
        .expect("first model page");
    assert!(first.status.success());
    let model = String::from_utf8(first.stdout).expect("UTF-8 model output");
    let handle = model
        .lines()
        .find_map(|line| line.strip_prefix("@next srcq more "))
        .expect("short handle");
    let record_path = local
        .path()
        .join("srcq/query-spool-v1/continuations")
        .join(format!("{handle}.json"));
    let mut record: Value =
        serde_json::from_slice(&fs::read(&record_path).expect("continuation record"))
            .expect("continuation JSON");
    record["payload"]["limit"] = Value::from(999);
    fs::write(
        &record_path,
        serde_json::to_vec(&record).expect("tampered continuation JSON"),
    )
    .expect("tamper continuation");
    let tampered = srcq(directory.path(), local.path())
        .args(["more", handle])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &log)
        .output()
        .expect("tampered continuation");
    assert_eq!(tampered.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("expired or is unavailable"));
    assert_eq!(
        fs::read_to_string(log)
            .expect("invocation log")
            .lines()
            .count(),
        1,
        "invalid continuation must not rescan the backend"
    );
}

#[test]
fn doctors_report_available_engines_without_version_admission() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    for backend in ["rg", "fd", "scc"] {
        let output = srcq(directory.path(), local.path())
            .args(["query", backend, "doctor", "--output", "machine"])
            .output()
            .expect("doctor");
        assert!(
            output.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let document = yaml(&output.stdout);
        assert_eq!(document["_sgy"]["ok"], true);
        assert!(document["observed_version"].is_string());
        assert!(document.get("expected_version").is_none());
    }
}

#[test]
fn scc_future_protocol_projects_pages_and_preserves_snapshot_identity() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let engine = env!("CARGO_BIN_EXE_srcq-native-fixture");
    let first = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--output",
            "machine",
            "--view",
            "files",
            "--limit",
            "2",
            "--engine",
            engine,
            "--",
            "--by-file",
            "--fixture-scc-files=5",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .output()
        .expect("future scc first page");
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first = yaml(&first.stdout);
    assert_eq!(first["files"].as_array().expect("files").len(), 2);
    assert_eq!(first["files"][0]["path"], "src/file-0.rs");
    assert_eq!(first["_sgy"]["result_total"], 5);
    assert_eq!(first["_sgy"]["complete"]["display"], false);
    let cursor = first["_sgy"]["next_cursor"]
        .as_str()
        .expect("cursor")
        .to_owned();
    let snapshot = first["_sgy"]["query_snapshot"]
        .as_str()
        .expect("snapshot")
        .to_owned();

    let second = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--output",
            "machine",
            "--view",
            "auto",
            "--limit",
            "2",
            "--engine",
            engine,
            "--after",
            &cursor,
            "--",
            "--by-file",
            "--fixture-scc-files=5",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .output()
        .expect("future scc second page");
    assert!(second.status.success());
    let second = yaml(&second.stdout);
    assert_eq!(second["files"].as_array().expect("files").len(), 2);
    assert_eq!(second["files"][0]["path"], "src/file-2.rs");
    assert_eq!(second["_sgy"]["query_snapshot"], snapshot);
}

#[test]
fn scc_files_model_uses_a_tree_but_hotspots_keep_rank_order() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let engine = env!("CARGO_BIN_EXE_srcq-native-fixture");
    let files = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--view",
            "files",
            "--limit",
            "20",
            "--model-token-budget",
            "100000",
            "--engine",
            engine,
            "--",
            "--by-file",
            "--fixture-scc-files=12",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .output()
        .expect("tree scc files");
    assert!(
        files.status.success(),
        "{}",
        String::from_utf8_lossy(&files.stderr)
    );
    let files = String::from_utf8(files.stdout).expect("UTF-8 tree files");
    assert!(files.starts_with("path(tree)\tlanguage\tlines\tcode\tcomments"));
    assert!(files.contains("\nsrc/\n  file-0.rs\tRust\t"));
    assert!(!files.contains("src/file-0.rs language="));

    let hotspots = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--view",
            "hotspots",
            "--limit",
            "20",
            "--engine",
            engine,
            "--",
            "--by-file",
            "--fixture-scc-files=12",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .output()
        .expect("ranked scc hotspots");
    assert!(hotspots.status.success());
    let hotspots = String::from_utf8(hotspots.stdout).expect("UTF-8 hotspots");
    assert!(!hotspots.contains("path(tree)"));
    assert!(hotspots
        .lines()
        .all(|line| { line.starts_with("src/file-") || line.starts_with('@') || line.is_empty() }));
}

#[test]
fn direct_scc_large_file_sets_obey_the_hard_complete_limit() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args(["scc", "--by-file", "--fixture-scc-files=513", "."])
        .env("SRCQ_SCC_PATH", env!("CARGO_BIN_EXE_srcq-native-fixture"))
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .output()
        .expect("large direct scc result");
    assert!(output.status.success());
    let model = String::from_utf8(output.stdout).expect("large scc model");
    assert!(model.contains("@more shown="));
    assert!(model.contains("omitted="));
    assert!(model.contains("shown=80"));
    assert!(model.contains("@next srcq more q"));
    assert!(!model
        .lines()
        .any(|line| line.starts_with("@more ") && line.contains("after=")));
}

#[test]
fn scc_json2_discards_cost_estimates_and_changed_model_protocol_falls_back_once() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let engine = env!("CARGO_BIN_EXE_srcq-native-fixture");
    let json2 = srcq(directory.path(), local.path())
        .args([
            "query", "scc", "exec", "--output", "machine", "--engine", engine, "--", "--format",
            "json2", ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .output()
        .expect("scc json2");
    assert!(json2.status.success());
    let json2 = yaml(&json2.stdout);
    assert_eq!(json2["languages"][0]["name"], "Rust");
    assert!(json2.get("estimatedCost").is_none());

    let log = directory.path().join("scc-invocations.log");
    let changed = srcq(directory.path(), local.path())
        .args(["query", "scc", "exec", "--engine", engine, "--", "."])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "changed")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &log)
        .output()
        .expect("changed scc protocol");
    assert!(changed.status.success());
    assert_eq!(changed.stdout, b"future-scc-protocol\n");
    assert!(String::from_utf8_lossy(&changed.stderr).contains("bounded native output"));
    assert_eq!(
        fs::read_to_string(&log)
            .expect("scc invocation log")
            .lines()
            .count(),
        1
    );

    fs::write(&log, b"").expect("reset scc invocation log");
    let machine = srcq(directory.path(), local.path())
        .args([
            "query", "scc", "exec", "--output", "machine", "--engine", engine, "--", ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "changed")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &log)
        .output()
        .expect("changed scc machine protocol");
    assert_eq!(machine.status.code(), Some(124));
    assert!(machine.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(&log)
            .expect("scc machine invocation log")
            .lines()
            .count(),
        1
    );
}

#[test]
fn scc_missing_format_value_is_not_hidden_and_files_view_requires_by_file() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let defaults = srcq(directory.path(), local.path())
        .args([
            "query", "scc", "defaults", "--output", "machine", "--", "--format",
        ])
        .output()
        .expect("scc missing format defaults");
    assert!(defaults.status.success());
    let defaults = yaml(&defaults.stdout);
    assert_eq!(
        defaults["injected_argv"]
            .as_array()
            .expect("injected")
            .len(),
        0
    );
    assert_eq!(
        defaults["effective_argv"]
            .as_array()
            .expect("effective")
            .len(),
        1
    );

    let invocation_log = directory.path().join("invalid-scc-view.log");
    let rejected = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--view",
            "files",
            "--engine",
            env!("CARGO_BIN_EXE_srcq-native-fixture"),
            "--",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &invocation_log)
        .output()
        .expect("invalid scc files view");
    assert_eq!(rejected.status.code(), Some(125));
    assert!(
        !invocation_log.exists(),
        "invalid view must fail before engine execution"
    );
}

#[test]
fn scc_native_errors_and_output_side_effects_are_not_replayed() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let engine = env!("CARGO_BIN_EXE_srcq-native-fixture");
    let error = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--engine",
            engine,
            "--",
            "--fixture-exit=7",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_SCC_PROTOCOL", "valid")
        .output()
        .expect("scc native error");
    assert_eq!(error.status.code(), Some(7));

    let empty_error = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--engine",
            engine,
            "--",
            "--fixture-empty",
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .output()
        .expect("empty scc native error");
    assert_eq!(empty_error.status.code(), Some(2));
    assert!(empty_error.stdout.is_empty());

    let log = directory.path().join("scc-side-effect.log");
    let created = directory.path().join("scc-created.txt");
    let side_effect = srcq(directory.path(), local.path())
        .args([
            "query",
            "scc",
            "exec",
            "--engine",
            engine,
            "--",
            "--output",
            "report.json",
            &format!("--fixture-create={}", created.display()),
        ])
        .env("SRCQ_FIXTURE_VERSION", "scc version 99.0.0")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &log)
        .output()
        .expect("scc output passthrough");
    assert!(side_effect.status.success());
    assert!(created.is_file());
    assert_eq!(
        fs::read_to_string(log)
            .expect("side effect invocation log")
            .lines()
            .count(),
        1
    );
}

#[test]
fn future_version_with_current_protocol_executes_and_projects() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--engine",
            env!("CARGO_BIN_EXE_srcq-native-fixture"),
            "--",
            "future",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "ripgrep 99.0.0")
        .env("SRCQ_FIXTURE_RG_PROTOCOL", "valid")
        .output()
        .expect("future protocol-compatible rg");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("UTF-8 model output"),
        "src/future.rs:1:future evidence\n"
    );

    let doctor = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "doctor",
            "--output",
            "machine",
            "--engine",
            env!("CARGO_BIN_EXE_srcq-native-fixture"),
        ])
        .env("SRCQ_FIXTURE_VERSION", "ripgrep 99.0.0")
        .output()
        .expect("future version doctor");
    assert!(doctor.status.success());
    let document = yaml(&doctor.stdout);
    assert_eq!(document["_sgy"]["ok"], true);
    assert_eq!(document["observed_version"], "ripgrep 99.0.0");
    assert!(document.get("expected_version").is_none());
}

#[test]
fn changed_structured_output_falls_back_once_only_for_model_read_queries() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let invocation_log = local.path().join("invocations.log");
    let actual_calls = || {
        fs::read_to_string(&invocation_log)
            .expect("invocation log")
            .lines()
            .count()
    };
    let output = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--engine",
            env!("CARGO_BIN_EXE_srcq-native-fixture"),
            "--",
            "future",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "ripgrep 99.0.0")
        .env("SRCQ_FIXTURE_RG_PROTOCOL", "changed")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &invocation_log)
        .output()
        .expect("model fallback");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"future-protocol-record\n");
    assert!(String::from_utf8_lossy(&output.stderr).contains("bounded native output"));
    assert_eq!(
        actual_calls(),
        1,
        "the captured read result must be reused when it is already safe text"
    );

    fs::write(&invocation_log, b"").expect("reset invocation log");
    let machine = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--engine",
            env!("CARGO_BIN_EXE_srcq-native-fixture"),
            "--",
            "future",
            ".",
        ])
        .env("SRCQ_FIXTURE_VERSION", "ripgrep 99.0.0")
        .env("SRCQ_FIXTURE_RG_PROTOCOL", "changed")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &invocation_log)
        .output()
        .expect("machine conversion failure");
    assert_eq!(machine.status.code(), Some(124));
    assert!(String::from_utf8_lossy(&machine.stderr).contains("cannot convert native query output"));
    assert!(machine.stdout.is_empty());
    assert_eq!(actual_calls(), 1);
}

#[test]
fn side_effect_passthrough_is_not_version_probed_or_replayed() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let invocation_log = directory.path().join("side-effect-invocations.log");
    let created = directory.path().join("created.txt");
    let output = srcq(directory.path(), local.path())
        .args([
            "query",
            "fd",
            "exec",
            "--engine",
            env!("CARGO_BIN_EXE_srcq-native-fixture"),
            "--",
            "-x",
            &format!("--fixture-create={}", created.display()),
        ])
        .env("SRCQ_FIXTURE_VERSION", "fd 99.0.0")
        .env("SRCQ_FIXTURE_INVOCATION_LOG", &invocation_log)
        .output()
        .expect("side-effect passthrough");
    assert!(output.status.success());
    assert!(created.is_file());
    assert_eq!(
        fs::read_to_string(&invocation_log)
            .expect("side-effect invocation log")
            .lines()
            .count(),
        1
    );
}

#[test]
fn rg_resumes_the_same_exact_snapshot_and_selected_view() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let first = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--output", "machine", "--view", "auto", "--limit", "1", "--",
            "-n", "-F", "alpha", ".",
        ])
        .output()
        .expect("first page");
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&first.stdout).lines().count(),
        1,
        "structured query results use one compact JSON line"
    );
    let first = yaml(&first.stdout);
    assert_eq!(first["_sgy"]["result_total"], 3);
    assert_eq!(first["_sgy"]["complete"]["display"], false);
    let snapshot = first["_sgy"]["query_snapshot"]
        .as_str()
        .expect("snapshot id");
    let cursor = first["_sgy"]["next_cursor"].as_str().expect("next cursor");
    let selected_view = cursor
        .split('.')
        .nth(2)
        .expect("cursor-selected view")
        .to_owned();
    let second = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--view",
            "auto",
            "--limit",
            "1",
            "--receipt",
            "full",
            "--snapshot",
            snapshot,
            "--after",
            cursor,
            "--",
            "-n",
            "-F",
            "alpha",
            ".",
        ])
        .output()
        .expect("second page");
    assert!(second.status.success());
    let second = yaml(&second.stdout);
    assert_eq!(second["_sgy"]["query_snapshot"], snapshot);
    assert_eq!(second["_sgy"]["offset"], 1);
    assert_eq!(second["_sgy"]["view"], selected_view);
}

#[test]
fn dense_match_keeps_location_offsets_and_machine_detail() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    fs::write(directory.path().join("dense.txt"), "a".repeat(512)).expect("dense line");
    let run = |view, output| {
        let result = srcq(directory.path(), local.path())
            .args([
                "query",
                "rg",
                "exec",
                "--view",
                view,
                "--output",
                output,
                "--",
                "-j1",
                "-F",
                "a",
                "dense.txt",
            ])
            .output()
            .expect("dense query");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let text = String::from_utf8(run("records", "model")).expect("text");
    assert!(text.contains("@cut text=1"));
    let locations = String::from_utf8(run("locations", "model")).expect("locations");
    let offsets = (0..512)
        .map(|i| format!("{i}-{}", i + 1))
        .collect::<Vec<_>>()
        .join(",");
    assert!(locations.contains(&offsets));
    let records: Value = serde_json::from_slice(&run("records", "machine")).expect("machine");
    let matches = records["records"][0]["submatches"]
        .as_array()
        .expect("submatches");
    assert_eq!(matches.len(), 512);
    assert_eq!(matches[511]["match"]["text"], "a");
    assert_eq!(matches[511]["end"], 512);
}

#[test]
fn rg_records_view_is_executable_and_keeps_content() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--view",
            "records",
            "--receipt",
            "full",
            "--",
            "-n",
            "-F",
            "alpha",
            ".",
        ])
        .output()
        .expect("records query");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let document = yaml(&output.stdout);
    assert_eq!(document["_sgy"]["view"], "records");
    assert_eq!(document["records"].as_array().expect("records").len(), 3);
}

#[test]
fn default_receipt_is_sparse_and_full_receipt_keeps_diagnostics() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let sparse = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--output", "machine", "--", "-F", "beta", "src/a.ts",
        ])
        .output()
        .expect("sparse receipt");
    assert!(sparse.status.success());
    let sparse = yaml(&sparse.stdout);
    assert_eq!(sparse["_sgy"]["schema"], "sgy.query.result/v2");
    assert_eq!(sparse["_sgy"]["result_total"], 1);
    assert_eq!(sparse["_sgy"]["complete"]["result"], true);
    assert_eq!(sparse["_sgy"]["complete"]["display"], true);
    assert_eq!(sparse["_sgy"]["complete"]["content"], true);
    for omitted in [
        "backend",
        "engine_version",
        "mode",
        "view",
        "native_exit",
        "query_snapshot",
        "displayed",
        "omitted",
        "offset",
        "next_cursor",
        "stdout_bytes",
        "stderr_bytes",
    ] {
        assert!(
            sparse["_sgy"].get(omitted).is_none(),
            "default receipt unexpectedly contains {omitted}"
        );
    }

    let full = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--receipt",
            "full",
            "--",
            "-F",
            "beta",
            "src/a.ts",
        ])
        .output()
        .expect("full receipt");
    assert!(full.status.success());
    let full = yaml(&full.stdout);
    assert_eq!(full["_sgy"]["schema"], "sgy.query.result/v1");
    assert_eq!(full["_sgy"]["backend"], "rg");
    assert!(full["_sgy"]["engine_version"].is_string());
    assert!(full["_sgy"]["query_snapshot"].is_string());
}

#[test]
fn semantic_views_page_their_own_result_units() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");

    let summary = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--output", "machine", "--view", "summary", "--limit", "1",
            "--", "-n", "-F", "alpha", ".",
        ])
        .output()
        .expect("summary query");
    assert!(summary.status.success());
    let summary = yaml(&summary.stdout);
    assert_eq!(summary["summary"]["matches"], 3);
    assert_eq!(summary["_sgy"]["result_total"], 3);
    assert_eq!(summary["_sgy"]["complete"]["display"], true);
    assert_eq!(summary["_sgy"]["complete"]["content"], false);
    assert!(summary["_sgy"].get("next_cursor").is_none());

    let full_summary = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--view",
            "summary",
            "--limit",
            "1",
            "--receipt",
            "full",
            "--",
            "-n",
            "-F",
            "alpha",
            ".",
        ])
        .output()
        .expect("full summary query");
    assert!(full_summary.status.success());
    let full_summary = yaml(&full_summary.stdout);
    assert_eq!(full_summary["_sgy"]["displayed"], 3);
    assert_eq!(full_summary["_sgy"]["omitted"], 0);
    assert_eq!(full_summary["_sgy"]["display_complete"], true);
    assert!(full_summary["_sgy"]["next_cursor"].is_null());

    let files = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--output", "machine", "--view", "files", "--limit", "1", "--",
            "-n", "-F", "alpha", ".",
        ])
        .output()
        .expect("files query");
    assert!(files.status.success());
    let files = yaml(&files.stdout);
    assert_eq!(files["_sgy"]["result_total"], 2);
    assert_eq!(files["files"].as_array().expect("files").len(), 1);
    assert!(files["_sgy"]["next_cursor"].is_string());

    let locations = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--view",
            "locations",
            "--limit",
            "1",
            "--",
            "-n",
            "-C",
            "1",
            "-F",
            "alpha",
            ".",
        ])
        .output()
        .expect("locations query");
    assert!(locations.status.success());
    let locations = yaml(&locations.stdout);
    assert_eq!(locations["_sgy"]["result_total"], 3);
    assert_eq!(
        locations["locations"].as_array().expect("locations").len(),
        1
    );
}

#[test]
fn locked_orphan_does_not_discard_a_new_query_or_break_paging() {
    use std::os::windows::fs::OpenOptionsExt;
    let project = fixture();
    let local = tempfile::tempdir().expect("isolated profile");
    let handles = local.path().join("srcq/query-spool-v1/continuations");
    fs::create_dir_all(&handles).expect("old spool");
    let stale = handles.join("q7.json");
    let record = serde_json::json!({
        "schema":"sgy.query.continuation/v1","handle":"q7",
        "payload":{"cursor":format!("q1.{}.flat.1", "b".repeat(32))}
    });
    fs::write(&stale, record.to_string()).expect("old handle");
    // Allow another reader, deny deletion as a Windows file viewer can.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&stale)
        .expect("hold");
    let run = |args: &[&str]| {
        let output = srcq(project.path(), local.path())
            .args(args)
            .output()
            .expect("query");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        (
            String::from_utf8(output.stdout).expect("text"),
            String::from_utf8(output.stderr).expect("stderr"),
        )
    };
    let (page, warning) = run(&[
        "query", "rg", "exec", "--limit", "1", "--", "-F", "alpha", ".",
    ]);
    assert!(warning.contains("cache maintenance deferred"), "{warning}");
    assert!(page.contains("@next srcq more q8"));
    assert!(stale.exists());
    drop(held);
    let second = run(&["more", "q8"]).0;
    assert!(second.contains("alpha"));
    let (counts, warning) = run(&[
        "query", "rg", "exec", "--limit", "1", "--", "-c", "-F", "alpha", ".",
    ]);
    assert!(!warning.contains("deferred"), "{warning}");
    assert!(!stale.exists());
    let next = counts
        .lines()
        .find_map(|l| l.strip_prefix("@next srcq more "))
        .expect("next count");
    let last = run(&["more", next]).0;
    assert!(!last.contains("@more"));
    assert_ne!(counts.lines().next(), last.lines().next());
}

#[test]
fn complete_sparse_queries_do_not_leave_unusable_snapshots() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--output", "machine", "--", "-F", "beta", "src/a.ts",
        ])
        .output()
        .expect("complete sparse query");
    assert!(output.status.success());
    assert!(
        !local.path().join("srcq/query-spool-v1").exists(),
        "a complete sparse receipt exposes no cursor and should not persist a snapshot"
    );
}

#[test]
fn summary_views_are_terminal_across_structured_modes() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let cases = [
        vec![
            "query", "fd", "exec", "--output", "machine", "--view", "summary", "--limit", "1",
            "--", ".", ".",
        ],
        vec![
            "query", "rg", "exec", "--output", "machine", "--view", "summary", "--limit", "1",
            "--", "--files", ".",
        ],
        vec![
            "query", "rg", "exec", "--output", "machine", "--view", "summary", "--limit", "1",
            "--", "-c", "-F", "alpha", ".",
        ],
        vec![
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--view",
            "summary",
            "--limit",
            "1",
            "--",
            "--vimgrep",
            "-F",
            "alpha",
            ".",
        ],
        vec![
            "query", "scc", "exec", "--output", "machine", "--view", "summary", "--limit", "1",
            "--", ".",
        ],
    ];
    for args in cases {
        let output = srcq(directory.path(), local.path())
            .args(args)
            .output()
            .expect("summary mode");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let document = yaml(&output.stdout);
        assert_eq!(document["_sgy"]["complete"]["display"], true);
        assert!(document["_sgy"].get("next_cursor").is_none());
    }
}

#[test]
fn rg_no_match_is_complete_and_keeps_native_exit_one() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--output", "machine", "--", "-F", "absent", ".",
        ])
        .output()
        .expect("no match");
    assert_eq!(output.status.code(), Some(1));
    let document = yaml(&output.stdout);
    assert_eq!(document["_sgy"]["result_total"], 0);
    assert_eq!(document["_sgy"]["complete"]["result"], true);
    assert_eq!(document["_sgy"]["native_exit"], 1);
}

#[test]
fn fd_auto_tree_is_complete_and_print0_requires_artifact() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args([
            "query", "fd", "exec", "--output", "machine", "--view", "auto", "--", ".", ".",
        ])
        .output()
        .expect("fd tree");
    assert!(output.status.success());
    let document = yaml(&output.stdout);
    assert_eq!(document["_sgy"]["complete"]["result"], true);
    assert!(
        document["_sgy"]["result_total"]
            .as_u64()
            .expect("result total")
            >= 4
    );

    let rejected = srcq(directory.path(), local.path())
        .args(["fd", "--print0", ".", "."])
        .output()
        .expect("print0 rejection");
    assert_eq!(rejected.status.code(), Some(125));
    let artifact = directory.path().join("paths.bin");
    let accepted = srcq(directory.path(), local.path())
        .args([
            "query",
            "fd",
            "exec",
            "--output",
            "machine",
            "--artifact-out",
            artifact.to_str().expect("artifact path is UTF-8"),
            "--",
            "--print0",
            ".",
            ".",
        ])
        .output()
        .expect("print0 artifact");
    assert!(accepted.status.success());
    assert!(fs::read(artifact).expect("read artifact").contains(&0));
}

#[test]
fn fd_long_paths_resume_above_the_legacy_metadata_bound() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let run = |args: &[&str]| {
        srcq(directory.path(), local.path())
            .env("SRCQ_FIXTURE_VERSION", "fd large fixture")
            .env("SRCQ_FIXTURE_FD_LARGE", "1")
            .args(args)
            .output()
            .expect("fd fixture")
    };
    let first = run(&[
        "query",
        "fd",
        "exec",
        "--engine",
        env!("CARGO_BIN_EXE_srcq-native-fixture"),
        "--view",
        "flat",
        "--limit",
        "1",
        "--",
        ".",
    ]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let model = String::from_utf8(first.stdout).expect("model");
    let handle = model
        .lines()
        .find_map(|line| line.strip_prefix("@next srcq more "))
        .expect("next page");
    let second = run(&["more", handle]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(String::from_utf8_lossy(&second.stdout).contains(&format!("{:080}", 1)));
    let root = local.path().join("srcq/query-spool-v1");
    let dir = fs::read_dir(root)
        .expect("spool")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("meta.json").is_file())
        .expect("snapshot");
    assert!(fs::metadata(dir.join("meta.json")).expect("metadata").len() < 1024);
    assert_eq!(
        fs::metadata(dir.join("fd-types.bin"))
            .expect("type table")
            .len(),
        12_000
    );
    let mut codes = fs::read(dir.join("fd-types.bin")).expect("codes");
    codes[1] = 2;
    fs::write(dir.join("fd-types.bin"), codes).expect("tamper frozen type");
    let tampered = run(&["more", handle]);
    assert_eq!(tampered.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("identity mismatch"));
}

#[test]
fn fd_snapshot_freezes_path_types_and_multi_root_aliases() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let first = srcq(directory.path(), local.path())
        .args([
            "query", "fd", "exec", "--output", "machine", "--view", "flat", "--limit", "1", "--",
            "--type", "f", ".", "src",
        ])
        .output()
        .expect("first fd page");
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first = yaml(&first.stdout);
    let snapshot = first["_sgy"]["query_snapshot"]
        .as_str()
        .expect("snapshot id");
    let cursor = first["_sgy"]["next_cursor"].as_str().expect("next cursor");
    fs::remove_file(directory.path().join("src/nested/b.ts"))
        .expect("mutate current filesystem after snapshot");
    let second = srcq(directory.path(), local.path())
        .args([
            "query",
            "fd",
            "exec",
            "--output",
            "machine",
            "--view",
            "flat",
            "--limit",
            "1",
            "--snapshot",
            snapshot,
            "--after",
            cursor,
            "--",
            "--type",
            "f",
            ".",
            "src",
        ])
        .output()
        .expect("second fd page");
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second = yaml(&second.stdout);
    assert_eq!(second["paths"][0]["path"], "src/nested/b.ts");
    assert_eq!(second["paths"][0]["type"], "file");
    let metadata_path = local
        .path()
        .join("srcq/query-spool-v1")
        .join(snapshot)
        .join("meta.json");
    let mut metadata: Value =
        serde_json::from_slice(&fs::read(&metadata_path).expect("read metadata"))
            .expect("parse metadata");
    metadata["fd_types"]["src/nested/b.ts"] = Value::String("dir".to_owned());
    fs::write(
        &metadata_path,
        serde_json::to_vec(&metadata).expect("serialize metadata"),
    )
    .expect("write metadata");
    let tampered = srcq(directory.path(), local.path())
        .args([
            "query",
            "fd",
            "exec",
            "--view",
            "flat",
            "--snapshot",
            snapshot,
            "--",
            "--type",
            "f",
            ".",
            "src",
        ])
        .output()
        .expect("tampered fd snapshot");
    assert_eq!(tampered.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("identity mismatch"));

    let roots = srcq(directory.path(), local.path())
        .args([
            "query", "fd", "exec", "--output", "machine", "--view", "tree", "--", ".", "src",
            "docs",
        ])
        .output()
        .expect("multi-root tree");
    assert!(
        roots.status.success(),
        "{}",
        String::from_utf8_lossy(&roots.stderr)
    );
    let roots = yaml(&roots.stdout);
    assert_eq!(roots["root_aliases"]["R0"], "src");
    assert_eq!(roots["root_aliases"]["R1"], "docs");
    assert_eq!(
        roots["unmapped"].as_array().expect("unmapped array").len(),
        0
    );

    let based = srcq(directory.path(), local.path())
        .args([
            "query", "fd", "exec", "--output", "machine", "--view", "flat", "--", "-Csrc",
            "--type", "f", ".", ".",
        ])
        .output()
        .expect("base-directory paths");
    assert!(
        based.status.success(),
        "{}",
        String::from_utf8_lossy(&based.stderr)
    );
    let based = yaml(&based.stdout);
    assert!(based["paths"]
        .as_array()
        .expect("path array")
        .iter()
        .all(|path| path["type"] == "file"));
}

#[test]
fn help_is_bounded_unless_raw_or_artifact_is_explicit() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--output", "machine", "--limit", "3", "--", "--help",
        ])
        .output()
        .expect("bounded help");
    assert!(output.status.success());
    let document = yaml(&output.stdout);
    assert_eq!(document["_sgy"]["schema"], "sgy.query.bounded-text/v2");
    assert_eq!(document["_sgy"]["displayed_lines"], 3);
    assert_eq!(document["_sgy"]["complete"]["display"], false);
    assert!(document["_sgy"].get("backend").is_none());
}

#[test]
fn artifact_is_an_exact_native_escape_for_adaptive_modes() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let artifact = directory.path().join("rg-native.bin");
    let wrapped = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--artifact-out",
            artifact.to_str().expect("artifact path is UTF-8"),
            "--",
            "-n",
            "-F",
            "alpha",
            "src/a.ts",
        ])
        .output()
        .expect("artifact escape");
    assert!(
        wrapped.status.success(),
        "{}",
        String::from_utf8_lossy(&wrapped.stderr)
    );
    let native = Command::new("rg.exe")
        .current_dir(directory.path())
        .args(["-n", "-F", "alpha", "src/a.ts"])
        .output()
        .expect("native rg");
    assert_eq!(wrapped.status.code(), native.status.code());
    assert_eq!(fs::read(artifact).expect("read artifact"), native.stdout);
    let manifest = yaml(&wrapped.stdout);
    assert_eq!(manifest["_sgy"]["schema"], "sgy.query.artifact/v1");
}

#[test]
fn native_option_delimiter_keeps_dash_prefixed_patterns_positional() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let rg = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--receipt",
            "full",
            "--",
            "-F",
            "--",
            "-needle",
            ".",
        ])
        .output()
        .expect("dash rg pattern");
    assert!(
        rg.status.success(),
        "{}",
        String::from_utf8_lossy(&rg.stderr)
    );
    let rg = yaml(&rg.stdout);
    assert_eq!(rg["_sgy"]["result_total"], 1);
    assert_eq!(rg["_sgy"]["mode"], "RG-SEARCH-TEXT");

    let fd = srcq(directory.path(), local.path())
        .args([
            "query",
            "fd",
            "exec",
            "--view",
            "flat",
            "--receipt",
            "full",
            "--",
            "--",
            "-dash",
            ".",
        ])
        .output()
        .expect("dash fd pattern");
    assert!(
        fd.status.success(),
        "{}",
        String::from_utf8_lossy(&fd.stderr)
    );
    let fd = yaml(&fd.stdout);
    assert_eq!(fd["paths"][0]["path"], "-dash.txt");
    assert_eq!(fd["_sgy"]["mode"], "FD-PATHS");
}

#[test]
fn native_error_is_bounded_and_never_reported_as_a_complete_empty_query() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let output = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--output",
            "machine",
            "--max-text-chars",
            "40",
            "--",
            "(",
            ".",
        ])
        .output()
        .expect("invalid rg pattern");
    assert_eq!(output.status.code(), Some(2));
    let document = yaml(&output.stdout);
    assert_eq!(document["_sgy"]["complete"]["result"], false);
    assert_eq!(document["_sgy"]["native_exit"], 2);
    assert!(
        output.stderr.len() < 2_000,
        "stderr must remain model-visible bounded"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("native:"));
}

#[test]
fn explicit_rg_json_files_and_count_modes_remain_usable() {
    let directory = fixture();
    let local = tempfile::tempdir().expect("local app data");
    let json_output = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--receipt",
            "full",
            "--",
            "--json",
            "--sort",
            "path",
            "-F",
            "alpha",
            ".",
        ])
        .output()
        .expect("json");
    assert!(json_output.status.success());
    assert_eq!(yaml(&json_output.stdout)["_sgy"]["mode"], "RG-SEARCH-JSON");
    let lossless_output = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--view", "lossless", "--", "--json", "--sort", "path", "-F",
            "alpha", ".",
        ])
        .output()
        .expect("lossless json");
    assert!(lossless_output.status.success());
    let lossless = yaml(&lossless_output.stdout);
    assert!(lossless["events"]
        .as_array()
        .expect("lossless events")
        .iter()
        .any(|event| event["type"] == "summary"));
    assert!(
        lossless["_sgy"]["result_total"]
            .as_u64()
            .expect("result total")
            > 6
    );

    let files_output = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--view",
            "files",
            "--receipt",
            "full",
            "--",
            "--files",
            "--sort",
            "path",
            ".",
        ])
        .output()
        .expect("files");
    assert!(files_output.status.success());
    let files = yaml(&files_output.stdout);
    assert_eq!(files["_sgy"]["mode"], "RG-FILES");
    assert!(files["files"].as_array().expect("files array").len() >= 2);

    let count_output = srcq(directory.path(), local.path())
        .args([
            "query",
            "rg",
            "exec",
            "--receipt",
            "full",
            "--",
            "--count-matches",
            "--sort",
            "path",
            "-F",
            "alpha",
            ".",
        ])
        .output()
        .expect("count");
    assert!(count_output.status.success());
    let counts = yaml(&count_output.stdout);
    assert_eq!(counts["_sgy"]["mode"], "RG-COUNT-MATCHES");
    assert_eq!(counts["counts"].as_array().expect("counts array").len(), 2);

    let invalid_view = srcq(directory.path(), local.path())
        .args([
            "query", "rg", "exec", "--view", "grouped", "--", "--files", ".",
        ])
        .output()
        .expect("invalid mode view");
    assert_eq!(invalid_view.status.code(), Some(125));
}
