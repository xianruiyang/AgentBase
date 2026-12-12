use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use srcq_core::process::{
    run, run_rg_passthrough, CancellationKind, CancellationToken, ProcessError, ProcessRequest,
    StdinMode,
};
use tempfile::tempdir;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_srcq-process-fixture"))
}

fn request(cwd: &Path, arguments: &[&str]) -> ProcessRequest {
    let mut request = ProcessRequest::new(fixture(), cwd);
    request.args = arguments.iter().map(OsString::from).collect();
    request.forward_stderr = false;
    request
}

#[test]
fn drains_large_stdout_and_stderr_concurrently() {
    let directory = tempdir().expect("temp directory");
    let bytes = 4 * 1024 * 1024;
    let outcome = run(request(directory.path(), &["dual", &bytes.to_string()]))
        .expect("dual-stream fixture must complete");

    assert_eq!(outcome.exit_code(), 0);
    assert_eq!(outcome.output.stdout_bytes, bytes as u64);
    assert_eq!(outcome.output.stderr_bytes, bytes as u64);
    assert!(outcome
        .output
        .read_stdout()
        .expect("read stdout")
        .iter()
        .all(|byte| *byte == b'o'));
    assert!(outcome
        .output
        .read_stderr()
        .expect("read stderr")
        .iter()
        .all(|byte| *byte == b'e'));
}

#[test]
fn capture_limit_terminates_unbounded_native_output() {
    let directory = tempdir().expect("temp directory");
    let mut process = request(directory.path(), &["dual", &(2 * 1024 * 1024).to_string()]);
    process.max_stdout_bytes = Some(64 * 1024);
    process.max_stderr_bytes = Some(64 * 1024);
    let error = run(process).expect_err("capture limit must reject oversized output");
    assert!(error.to_string().contains("capture limit"));
}

#[test]
fn copies_binary_stdin_and_closes_pipe_for_eof() {
    let directory = tempdir().expect("temp directory");
    let input = vec![0, b'a', 0xff, b'\n', 0, b'z'];
    let mut process = request(directory.path(), &["echo-stdin"]);
    process.stdin = StdinMode::Bytes(input.clone());
    let outcome = run(process).expect("stdin fixture must complete");

    assert_eq!(outcome.exit_code(), 0);
    assert_eq!(outcome.output.read_stdout().expect("read stdout"), input);
    assert!(outcome
        .output
        .read_stderr()
        .expect("read stderr")
        .is_empty());
}

#[test]
fn preserves_native_nonzero_exit_with_complete_stdout() {
    let directory = tempdir().expect("temp directory");
    let outcome = run(request(directory.path(), &["exit", "37", "{\"ok\":true}"]))
        .expect("exit fixture must complete");

    assert_eq!(outcome.exit_code(), 37);
    assert_eq!(
        outcome.output.read_stdout().expect("read stdout"),
        br#"{"ok":true}"#
    );
    assert!(outcome.cancellation.is_none());
}

#[test]
fn cancellation_terminates_the_descendant_tree() {
    let directory = tempdir().expect("temp directory");
    let heartbeat = directory.path().join("heartbeat");
    let heartbeat_argument = heartbeat.to_string_lossy().into_owned();
    let token = CancellationToken::new();
    let mut process = request(directory.path(), &["tree", &heartbeat_argument]);
    process.cancellation = token.clone();
    process.poll_interval = Duration::from_millis(5);
    process.grace_period = Duration::from_millis(150);

    let trigger = thread::spawn(move || {
        thread::sleep(Duration::from_millis(180));
        token.cancel(CancellationKind::External);
    });
    let outcome = run(process).expect("cancelled tree fixture must be reaped");
    trigger.join().expect("cancellation trigger");

    assert_eq!(outcome.exit_code(), 143);
    assert!(outcome.cancellation.is_some());
    let size_after_exit = fs::metadata(&heartbeat)
        .expect("leaf created heartbeat")
        .len();
    thread::sleep(Duration::from_millis(250));
    assert_eq!(
        fs::metadata(&heartbeat)
            .expect("heartbeat remains inspectable")
            .len(),
        size_after_exit,
        "descendant continued running after process outcome"
    );
}

#[test]
fn timeout_terminates_the_descendant_tree() {
    for passthrough in [false, true] {
        let directory = tempdir().expect("temp directory");
        let heartbeat = directory.path().join("timeout-heartbeat");
        let heartbeat_argument = heartbeat.to_string_lossy().into_owned();
        let mut process = request(directory.path(), &["tree", &heartbeat_argument]);
        process.timeout = Some(Duration::from_millis(350));

        let error = if passthrough {
            run_rg_passthrough(
                &process.program,
                &process.cwd,
                process.args,
                process.timeout,
            )
            .expect_err("timed-out passthrough tree fixture must be reaped")
        } else {
            run(process).expect_err("timed-out captured tree fixture must be reaped")
        };
        assert!(matches!(error, ProcessError::Timeout { .. }));
        assert_eq!(error.wrapper_exit_code(), 124);

        let size_after_exit = fs::metadata(&heartbeat)
            .expect("leaf created timeout heartbeat")
            .len();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            fs::metadata(&heartbeat)
                .expect("timeout heartbeat remains inspectable")
                .len(),
            size_after_exit,
            "descendant continued running after process timeout"
        );
    }
}

#[test]
fn forced_owner_exit_terminates_the_descendant_tree() {
    struct Owner(Child);
    impl Drop for Owner {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let directory = tempdir().expect("temp directory");
    let heartbeat = directory.path().join("forced-owner-heartbeat");
    let mut owner = Owner(
        Command::new(fixture())
            .current_dir(directory.path())
            .arg("own-tree")
            .arg(&heartbeat)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start runner owner"),
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while fs::metadata(&heartbeat).map_or(true, |metadata| metadata.len() == 0) {
        assert!(Instant::now() < deadline, "descendant did not start");
        assert!(owner.0.try_wait().expect("check owner").is_none());
        thread::sleep(Duration::from_millis(10));
    }
    // TerminateProcess bypasses the runner and Rust Drop; only the OS Job remains.
    owner.0.kill().expect("force owner exit");
    owner.0.wait().expect("reap owner");
    thread::sleep(Duration::from_millis(100));
    let size_after_exit = fs::metadata(&heartbeat).expect("heartbeat exists").len();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        fs::metadata(&heartbeat).expect("heartbeat remains").len(),
        size_after_exit,
        "descendant continued after its runner owner was forcibly terminated"
    );
}
