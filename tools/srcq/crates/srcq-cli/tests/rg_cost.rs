use std::{
    fs::{self, OpenOptions},
    path::PathBuf,
    process::{Command, Output},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use fs2::FileExt;
use serde_json::Value;

struct Fixture {
    project: tempfile::TempDir,
    local: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let project = tempfile::tempdir().expect("project");
        fs::write(project.path().join("input.txt"), "needle\n").expect("input");
        Self {
            project,
            local: tempfile::tempdir().expect("local state"),
        }
    }

    fn command(&self, wrapper: &[&str], native: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_srcq"));
        command
            .current_dir(self.project.path())
            .env("LOCALAPPDATA", self.local.path())
            .env("APPDATA", self.local.path())
            .env("USERPROFILE", self.local.path())
            .env_remove("RIPGREP_CONFIG_PATH")
            .env("SRCQ_FIXTURE_VERSION", "ripgrep cost fixture")
            .env("SRCQ_FIXTURE_RG_PROTOCOL", "valid")
            .env("SRCQ_FIXTURE_INVOCATION_LOG", self.log())
            .args(["query", "rg", "exec", "--engine"])
            .arg(env!("CARGO_BIN_EXE_srcq-native-fixture"))
            .args(wrapper)
            .arg("--")
            .args(native);
        command
    }

    fn query(&self, wrapper: &[&str]) -> Output {
        self.command(wrapper, &["-F", "needle", "input.txt"])
            .output()
            .expect("srcq query")
    }

    fn log(&self) -> PathBuf {
        self.local.path().join("native.log")
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.log()).map_or(0, |text| text.lines().count())
    }

    fn history(&self) -> PathBuf {
        self.local.path().join("srcq/rg-cost-v1/history.json")
    }

    fn set_seconds(&self, seconds: f64) {
        let mut history: Value =
            serde_json::from_slice(&fs::read(self.history()).expect("learned history"))
                .expect("history JSON");
        assert_eq!(history["schema"], "srcq.rg-cost/v1");
        let entries = history["entries"].as_array_mut().expect("entries");
        assert_eq!(entries.len(), 1);
        // Test-only historical duration; no test waits 10 or 60 seconds.
        entries[0]["seconds"] = Value::from(seconds);
        entries[0]["recorded"] = Value::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_secs(),
        );
        fs::write(
            self.history(),
            serde_json::to_vec(&history).expect("encode history"),
        )
        .expect("write fixture history");
    }
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).expect("UTF-8 diagnostic")
}

#[test]
fn historical_cost_warns_blocks_and_force_executes_without_long_queries() {
    let fixture = Fixture::new();
    let first = fixture.query(&[]);
    assert!(first.status.success(), "{}", stderr(&first));
    assert!(stderr(&first).is_empty());
    assert_eq!(
        fixture.calls(),
        1,
        "counting must not start a native sample"
    );
    assert!(fixture.history().is_file());

    for (seconds, force, blocked, warning) in [
        (10.0, false, false, ""),
        (10.001, false, false, "@cost >10s\n"),
        (60.0, false, false, "@cost >10s\n"),
        (60.001, false, true, ""),
        (61.0, true, false, "@cost >60s\n"),
    ] {
        fixture.set_seconds(seconds);
        let before = fixture.calls();
        let output = fixture.query(if force { &["--force"] } else { &[] });
        if blocked {
            assert_eq!(output.status.code(), Some(123));
            assert!(output.stdout.is_empty());
            assert!(stderr(&output).starts_with("srcq: @cost >60s; blocked;"));
            assert!(stderr(&output).contains("query rg exec --force --"));
            assert_eq!(
                fixture.calls(),
                before,
                "blocked query started native search"
            );
        } else {
            assert!(output.status.success(), "{}", stderr(&output));
            assert_eq!(stderr(&output), warning);
            assert!(String::from_utf8_lossy(&output.stdout).contains("future evidence"));
            assert_eq!(fixture.calls(), before + 1);
        }
    }
}

#[test]
fn diagnostics_do_not_pollute_machine_raw_or_snapshot_errors() {
    let fixture = Fixture::new();
    assert!(fixture.query(&[]).status.success());
    fixture.set_seconds(11.0);
    let machine = fixture.query(&["--output", "machine"]);
    assert!(machine.status.success(), "{}", stderr(&machine));
    assert_eq!(stderr(&machine), "@cost >10s\n");
    let value: Value = serde_json::from_slice(&machine.stdout).expect("unpolluted machine JSON");
    assert!(value.get("_sgy").is_some());

    fixture.set_seconds(11.0);
    let raw = fixture.query(&["--view", "raw"]);
    assert!(raw.status.success(), "{}", stderr(&raw));
    assert_eq!(stderr(&raw), "@cost >10s\n");
    for line in raw
        .stdout
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
    {
        serde_json::from_slice::<Value>(line).expect("raw native JSON remains intact");
    }

    fixture.set_seconds(61.0);
    let before = fixture.calls();
    let continuation = fixture.query(&["--after", "invalid-cursor"]);
    assert_eq!(continuation.status.code(), Some(125));
    assert!(!stderr(&continuation).contains("@cost"));
    assert_eq!(fixture.calls(), before);

    let help = fixture.command(&[], &["--help"]).output().expect("help");
    assert!(help.status.success());
    assert!(stderr(&help).is_empty());
}

#[test]
fn cold_query_saves_observed_scope_while_full_scan_slots_are_busy() {
    let fixture = Fixture::new();
    assert!(!fixture.history().exists());
    let path = fixture.local.path().join("srcq/rg-cost-v1/last-probe.json");
    let slots = fixture.local.path().join("AppData/Local/srcq/rg-budget-v1");
    fs::create_dir_all(&slots).expect("isolated resource directory");
    let full_scan_locks = [0, 1].map(|index| {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(slots.join(format!("slot-{index}.lock")))
            .expect("scan slot file");
        FileExt::lock_exclusive(&file).expect("hold ordinary scan slot");
        file
    });
    let (result, probed_before_release, native_query_waited) = thread::scope(|scope| {
        let pending = scope.spawn(|| {
            fixture
                .command(&[], &["-F", "needle", "input.txt", "--max-count", "10"])
                .output()
                .expect("cold early-exit query")
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !path.is_file() && !pending.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let probed_before_release = path.is_file();
        let native_query_waited = !pending.is_finished() && !fixture.history().exists();
        thread::sleep(Duration::from_millis(150));
        drop(full_scan_locks);
        (
            pending.join().expect("query worker"),
            probed_before_release,
            native_query_waited,
        )
    });
    assert!(
        probed_before_release,
        "ordinary searches blocked estimation"
    );
    assert!(
        native_query_waited,
        "native execution bypassed its own limit"
    );
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(stderr(&result).is_empty());
    assert_eq!(fixture.calls(), 1);
    let value: Value = serde_json::from_slice(&fs::read(path).expect("cold directory probe"))
        .expect("machine-only probe facts");
    let learned: Value =
        serde_json::from_slice(&fs::read(fixture.history()).expect("scan history"))
            .expect("scan timing");
    let entry = &learned["entries"][0];
    assert!(entry["queue_seconds"].as_f64().expect("queue") >= 0.1);
    assert!(entry["seconds"].as_f64().expect("scan") > 0.0);
    assert!(entry["wrapper_seconds"].is_number());
    assert_eq!(value["schema"], "srcq.rg-scope-probe/v3");
    assert_eq!(value["kind"], "exact");
    assert_eq!(value["observed"]["files"], 1);
    assert_eq!(value["observed"]["bytes"], 7);
    assert!(value["estimate_queue_seconds"].is_number());
    assert_eq!(value["estimated_seconds"].as_f64(), Some(0.254));
    assert!(!String::from_utf8_lossy(&result.stdout).contains("observed"));
    assert_eq!(
        fs::read(fixture.project.path().join("input.txt")).expect("source preserved"),
        b"needle\n"
    );
}

#[test]
fn unpriced_wide_scope_can_complete_while_force_bypasses_the_scan_limit() {
    let fixture = Fixture::new();
    for index in 0..128 {
        let branch = fixture.project.path().join(format!("branch-{index:03}"));
        fs::create_dir(&branch).expect("branch");
        fs::write(branch.join("input.txt"), "needle\n").expect("branch input");
    }
    let normal = fixture
        .command(&["--view", "raw"], &["--no-ignore", "-F", "needle", "."])
        .output()
        .expect("bounded wide query");
    assert!(normal.status.success(), "{}", stderr(&normal));
    assert_eq!(stderr(&normal), "@cost scan<=60s\n");
    assert_eq!(fixture.calls(), 1);

    let forced = fixture
        .command(
            &["--view", "raw", "--force"],
            &["--no-ignore", "-F", "needle", "./"],
        )
        .output()
        .expect("forced wide query");
    assert!(forced.status.success(), "{}", stderr(&forced));
    assert_eq!(stderr(&forced), "@cost unknown (forced)\n");
    assert_eq!(normal.stdout, forced.stdout);
    assert_eq!(fixture.calls(), 2);
}
