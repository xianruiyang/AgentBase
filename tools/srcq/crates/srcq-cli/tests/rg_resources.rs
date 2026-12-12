use std::{
    io,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Children(Vec<Child>);

impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn srcq(cwd: &Path, profile: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_srcq"));
    command
        .current_dir(cwd)
        .env("USERPROFILE", profile)
        .env("LOCALAPPDATA", profile.join("AppData/Local"));
    command
}

#[test]
fn two_file_listing_pipelines_keep_stdin_semantics_and_finish() {
    let fixture = tempfile::tempdir().expect("fixture");
    let profile = tempfile::tempdir().expect("isolated resource and snapshot state");
    std::fs::write(fixture.path().join("needle.txt"), b"content\n").expect("source");
    let mut children = Children(Vec::new());
    // Start both stdin consumers first. They must not take the filesystem slots
    // required by their producers, even when their input has not arrived yet.
    for _ in 0..2 {
        children.0.push(
            srcq(fixture.path(), profile.path())
                .args([
                    "query",
                    "rg",
                    "exec",
                    "--view",
                    "raw",
                    "--",
                    "--no-config",
                    "-F",
                    "needle",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("stdin consumer"),
        );
    }
    let mut pumps = Vec::new();
    for consumer in 0..2 {
        let input = children.0[consumer].stdin.take().expect("consumer stdin");
        let mut producer = srcq(fixture.path(), profile.path())
            .args(["rg", "--no-config", "--files", "."])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("file producer");
        let output = producer.stdout.take().expect("producer stdout");
        pumps.push(thread::spawn(move || {
            io::copy(&mut { output }, &mut { input })
        }));
        children.0.push(producer);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut complete = true;
        for child in &mut children.0 {
            match child.try_wait().expect("pipeline status") {
                Some(status) => assert!(status.success(), "pipeline failed: {status}"),
                None => complete = false,
            }
        }
        if complete {
            break;
        }
        assert!(Instant::now() < deadline, "pipeline deadlocked");
        thread::sleep(Duration::from_millis(10));
    }
    for pump in pumps {
        pump.join().expect("pump thread").expect("pipeline bytes");
    }
    for child in &mut children.0[..2] {
        use io::Read;
        let mut output = String::new();
        child
            .stdout
            .take()
            .expect("consumer stdout")
            .read_to_string(&mut output)
            .expect("UTF-8");
        assert_eq!(output.trim(), "needle.txt");
    }
}

#[test]
fn capped_native_argv_preserves_results_and_invalid_thread_errors() {
    let fixture = tempfile::tempdir().expect("fixture");
    let profile = tempfile::tempdir().expect("isolated resource and snapshot state");
    std::fs::write(fixture.path().join("source.txt"), b"--threads=99\nneedle\n").expect("source");
    for argv in [
        vec!["--no-config", "-j0", "needle", "source.txt"],
        vec!["--no-config", "--threads=99", "needle", "source.txt"],
        vec!["--no-config", "-j", "1", "needle", "source.txt"],
        vec!["--no-config", "-e", "--threads=99", "source.txt"],
        vec!["--no-config", "-e", "--", "source.txt"],
        vec!["--no-config", "-jbad", "needle", "source.txt"],
        vec!["--no-config", "-j"],
        vec!["--no-config", "-e"],
        vec!["--no-config", "-f"],
    ] {
        let native = Command::new("rg.exe")
            .current_dir(fixture.path())
            .args(&argv)
            .output()
            .expect("native rg");
        let wrapped = srcq(fixture.path(), profile.path())
            .args(["query", "rg", "exec", "--view", "raw", "--"])
            .args(&argv)
            .output()
            .expect("wrapped rg");
        assert_eq!(wrapped.status.code(), native.status.code(), "{argv:?}");
        assert_eq!(wrapped.stdout, native.stdout, "{argv:?}");
        if !native.status.success() {
            assert!(!wrapped.stderr.is_empty());
        }
    }
    let model = srcq(fixture.path(), profile.path())
        .args(["rg", "--no-config", "-e", "--", "source.txt"])
        .output()
        .expect("literal option-terminator pattern");
    assert!(
        model.status.success(),
        "{}",
        String::from_utf8_lossy(&model.stderr)
    );
    assert!(String::from_utf8_lossy(&model.stdout).contains("--threads=99"));
    let defaults = srcq(fixture.path(), profile.path())
        .args([
            "query",
            "rg",
            "defaults",
            "--output",
            "machine",
            "--",
            "--no-config",
            "-j0",
            "--",
            "needle",
            "source.txt",
        ])
        .output()
        .expect("resource defaults");
    assert!(defaults.status.success());
    let defaults = srcq_core::codec::parse_yaml_documents(&defaults.stdout)
        .expect("existing machine receipt")
        .remove(0);
    assert_eq!(defaults["engine_started"], false);
    let effective = defaults["effective_argv"]
        .as_array()
        .expect("effective argv");
    let terminator = effective
        .iter()
        .position(|arg| arg == "--")
        .expect("terminator");
    assert!(effective[terminator - 1]
        .as_str()
        .expect("thread argument")
        .starts_with("--threads="));
    assert_eq!(effective[terminator + 1], "needle");

    let config = profile.path().join("ripgrep.conf");
    for contents in ["--threads\n0\n", "--\n"] {
        std::fs::write(&config, contents).expect("native rg config");
        let argv = ["needle", "source.txt"];
        let native = Command::new("rg.exe")
            .current_dir(fixture.path())
            .env("RIPGREP_CONFIG_PATH", &config)
            .args(argv)
            .output()
            .expect("native config rg");
        let wrapped = srcq(fixture.path(), profile.path())
            .env("RIPGREP_CONFIG_PATH", &config)
            .args(["query", "rg", "exec", "--view", "raw", "--"])
            .args(argv)
            .output()
            .expect("wrapped config rg");
        assert_eq!(
            wrapped.status.code(),
            native.status.code(),
            "config {contents:?}: {}",
            String::from_utf8_lossy(&wrapped.stderr)
        );
        assert_eq!(wrapped.stdout, native.stdout, "config {contents:?}");
    }
}
