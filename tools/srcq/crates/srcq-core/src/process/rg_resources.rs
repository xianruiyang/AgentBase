//! One resource owner for gateway and symbol ripgrep consumers.
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use fs2::FileExt;

use super::{CancellationToken, ProcessError, StdinMode};

const SHORT_VALUES: &str = "ABCdEefgjMmrtT";
const LONG_VALUES: &[&str] = &[
    "--regexp",
    "--file",
    "--pre",
    "--pre-glob",
    "--dfa-size-limit",
    "--encoding",
    "--engine",
    "--max-count",
    "--regex-size-limit",
    "--threads",
    "--glob",
    "--iglob",
    "--ignore-file",
    "--max-depth",
    "--max-filesize",
    "--type",
    "--type-not",
    "--type-add",
    "--type-clear",
    "--after-context",
    "--before-context",
    "--color",
    "--colors",
    "--context",
    "--context-separator",
    "--field-context-separator",
    "--field-match-separator",
    "--hostname-bin",
    "--hyperlink-format",
    "--max-columns",
    "--path-separator",
    "--replace",
    "--sort",
    "--sortr",
    "--generate",
    "--label",
];

#[derive(Default, Debug)]
struct Arguments {
    missing_value: bool,
    threads: Option<usize>,
    explicit_pattern: bool,
    pattern_stdin: bool,
    positional: Vec<OsString>,
    files: bool,
    light: bool,
    no_config: bool,
    /// The actual option terminator, excluding values such as `-e --`.
    terminator: Option<usize>,
}

fn inspect(args: &[OsString]) -> Arguments {
    let mut result = Arguments::default();
    let mut index = 0;
    while index < args.len() {
        let Some(arg) = args[index].to_str() else {
            result.positional.push(args[index].clone());
            index += 1;
            continue;
        };
        if arg == "--" {
            result.terminator = Some(index);
            result.positional.extend_from_slice(&args[index + 1..]);
            break;
        }
        if arg.starts_with("--") {
            let (flag, attached) = arg
                .split_once('=')
                .map_or((arg, None), |(a, b)| (a, Some(b)));
            let value = if LONG_VALUES.contains(&flag) {
                if let Some(value) = attached {
                    Some(value)
                } else {
                    index += 1;
                    result.missing_value |= index >= args.len();
                    args.get(index).and_then(|value| value.to_str())
                }
            } else {
                None
            };
            match flag {
                "--threads" => result.threads = value.and_then(|value| value.parse().ok()),
                "--regexp" | "--file" => {
                    result.explicit_pattern = true;
                    result.pattern_stdin |= flag == "--file" && value == Some("-");
                }
                "--files" => result.files = true,
                "--help" | "--version" | "--type-list" | "--pcre2-version" | "--generate" => {
                    result.light = true
                }
                "--no-config" => result.no_config = true,
                _ => {}
            }
        } else if arg.starts_with('-') && arg != "-" {
            for (offset, flag) in arg[1..].char_indices() {
                if SHORT_VALUES.contains(flag) {
                    let tail = &arg[1 + offset + flag.len_utf8()..];
                    let value = if tail.is_empty() {
                        index += 1;
                        result.missing_value |= index >= args.len();
                        args.get(index).and_then(|value| value.to_str())
                    } else {
                        Some(tail)
                    };
                    match flag {
                        'j' => result.threads = value.and_then(|value| value.parse().ok()),
                        'e' | 'f' => {
                            result.explicit_pattern = true;
                            result.pattern_stdin |= flag == 'f' && value == Some("-");
                        }
                        _ => {}
                    }
                    break;
                }
                result.light |= matches!(flag, 'h' | 'V');
            }
        } else {
            result.positional.push(args[index].clone());
        }
        index += 1;
    }
    result
}

fn config_args(user: &Arguments) -> io::Result<Vec<OsString>> {
    if user.no_config {
        return Ok(Vec::new());
    }
    let Some(path) = std::env::var_os("RIPGREP_CONFIG_PATH").filter(|path| !path.is_empty()) else {
        return Ok(Vec::new());
    };
    Ok(std::fs::read_to_string(path)?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(OsString::from)
        .collect())
}

fn stdin_readable(stdin: &StdinMode) -> bool {
    match stdin {
        StdinMode::Null => false,
        StdinMode::Bytes(_) => true,
        StdinMode::Inherit => winapi_util::file::typ(winapi_util::HandleRef::stdin())
            .is_ok_and(|kind| kind.is_disk() || kind.is_pipe()),
    }
}

fn pure_stdin(args: &Arguments, readable: bool) -> bool {
    if args.files || args.pattern_stdin || !readable {
        return false;
    }
    let paths = if args.explicit_pattern {
        args.positional.as_slice()
    } else {
        let Some((_, paths)) = args.positional.split_first() else {
            return false;
        };
        paths
    };
    paths.iter().all(|path| path == "-")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Capacity {
    threads: usize,
    filesystem_scans: usize,
}

fn capacity_for_cpus(cpus: usize) -> Capacity {
    // Reserve one lane at the same thread cap as a real scan so calibration
    // stays representative while all ordinary scans are busy.
    let worker_budget = (cpus / 2).max(2);
    let threads = (worker_budget / 2).min(2);
    Capacity {
        threads,
        filesystem_scans: ((worker_budget - threads) / threads).min(2),
    }
}

fn capacity() -> Capacity {
    capacity_for_cpus(std::thread::available_parallelism().map_or(1, |count| count.get()))
}

fn budget_directory() -> io::Result<PathBuf> {
    // USERPROFILE, rather than cwd or a caller-selected TEMP, is shared by this user's invocations.
    let profile = std::env::var_os("USERPROFILE")
        .filter(|path| Path::new(path).is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "USERPROFILE is unavailable"))?;
    Ok(PathBuf::from(profile).join("AppData/Local/srcq/rg-budget-v1"))
}

/// Owns an OS file lock for a filesystem scan or cost estimate. Closing or
/// forcibly terminating the process releases the lock.
#[derive(Debug)]
pub struct RgResources {
    _slot: Option<File>,
}

impl RgResources {
    /// Read-only facts for conservative cost prediction. `None` leaves native
    /// validation and unsupported argument semantics entirely to ripgrep.
    /// Configuration is bounded here because prediction must remain cheap.
    pub fn cost_input(args: &[OsString]) -> Option<(bool, Vec<OsString>, Vec<OsString>, bool)> {
        let user = inspect(args);
        if !user.no_config {
            if let Some(path) = std::env::var_os("RIPGREP_CONFIG_PATH").filter(|p| !p.is_empty()) {
                if std::fs::metadata(path).ok()?.len() > 65_536 {
                    return None;
                }
            }
        }
        let mut effective = config_args(&user).ok()?;
        effective.extend_from_slice(args);
        let parsed = inspect(&effective);
        if parsed.missing_value {
            return None;
        }
        if parsed.light || pure_stdin(&parsed, stdin_readable(&StdinMode::Inherit)) {
            return Some((true, effective, Vec::new(), parsed.files));
        }
        // Use one argument grammar owner. Cost prediction only supports this
        // deliberately small subset; resource enforcement keeps its wider domain.
        let mut index = 0;
        while index < effective.len() {
            let arg = effective[index].to_str()?;
            if arg == "--" {
                break;
            }
            if arg.starts_with("--") {
                let (flag, attached) = arg.split_once('=').map_or((arg, false), |(a, _)| (a, true));
                if !matches!(
                    flag,
                    "--files"
                        | "--no-config"
                        | "--no-ignore"
                        | "--hidden"
                        | "--text"
                        | "--fixed-strings"
                        | "--ignore-case"
                        | "--case-sensitive"
                        | "--smart-case"
                        | "--vimgrep"
                        | "--column"
                        | "--no-column"
                        | "--word-regexp"
                        | "--line-regexp"
                        | "--line-number"
                        | "--no-line-number"
                        | "--with-filename"
                        | "--no-filename"
                        | "--json"
                        | "--null"
                        | "--count"
                        | "--count-matches"
                        | "--files-with-matches"
                        | "--files-without-match"
                        | "--invert-match"
                        | "--color"
                        | "--threads"
                        | "--regexp"
                        | "--glob"
                        | "--iglob"
                        | "--type"
                        | "--type-not"
                        | "--type-add"
                        | "--type-clear"
                        | "--max-depth"
                        | "--max-filesize"
                        | "--no-ignore-vcs"
                        | "--no-ignore-parent"
                        | "--no-ignore-global"
                        | "--no-ignore-dot"
                        | "--no-ignore-exclude"
                        | "--no-hidden"
                        | "--ignore"
                        | "--after-context"
                        | "--before-context"
                        | "--context"
                        | "--max-count"
                        | "--max-columns"
                        | "--encoding"
                        | "--multiline"
                        | "--multiline-dotall"
                        | "--crlf"
                        | "--pcre2"
                        | "--only-matching"
                        | "--trim"
                        | "--stats"
                        | "--quiet"
                ) {
                    return None;
                }
                if LONG_VALUES.contains(&flag) {
                    if !attached {
                        index += 1;
                    }
                } else if attached {
                    return None;
                }
            } else if arg.starts_with('-') && arg != "-" {
                for (offset, flag) in arg[1..].char_indices() {
                    if !"aFinsSwxnNHh0clLvIjegtTuABCmMEUoPq".contains(flag) {
                        return None;
                    }
                    if SHORT_VALUES.contains(flag) {
                        if arg[1 + offset + flag.len_utf8()..].is_empty() {
                            index += 1;
                        }
                        break;
                    }
                }
            }
            index += 1;
        }
        let mut paths = parsed.positional;
        if !parsed.files && !parsed.explicit_pattern {
            if paths.is_empty() {
                return None;
            }
            paths.remove(0);
        }
        if paths.is_empty() {
            paths.push(OsString::from("."));
        }
        if paths.iter().any(|p| p == "-") {
            return None;
        }
        Some((false, effective, paths, parsed.files))
    }

    /// Locate a safe insertion point, preserving missing-value native errors.
    #[must_use]
    pub fn injection_index(args: &[OsString]) -> Option<usize> {
        let parsed = inspect(args);
        (!parsed.missing_value).then_some(parsed.terminator.unwrap_or(args.len()))
    }

    /// Prepare execution-time resource arguments without acquiring a scan slot.
    /// This keeps the gateway's existing defaults/effective-argv receipt truthful.
    #[must_use]
    pub fn prepare_argv(args: &mut Vec<OsString>, stdin: &StdinMode) -> Vec<OsString> {
        prepare_argv(args, stdin).0
    }

    /// Wait for the per-user estimate lane. Ordinary searches never acquire it.
    pub fn acquire_estimate(deadline: Instant) -> Result<Self, ProcessError> {
        let directory = budget_directory().map_err(resource_error)?;
        Self::acquire_estimate_in(&directory, deadline)
    }

    fn acquire_estimate_in(directory: &Path, deadline: Instant) -> Result<Self, ProcessError> {
        let started = Instant::now();
        let timeout = deadline.saturating_duration_since(started);
        if timeout.is_zero() {
            return Err(ProcessError::Timeout { timeout });
        }
        std::fs::create_dir_all(directory).map_err(resource_error)?;
        let file = open_slot(&directory.join("estimate.lock")).map_err(resource_error)?;
        Self::wait_for_slot(
            vec![file],
            &CancellationToken::new(),
            started,
            Some(timeout),
        )
    }

    pub fn acquire(
        args: &mut Vec<OsString>,
        stdin: &StdinMode,
        cancellation: &CancellationToken,
        timeout: Option<Duration>,
    ) -> Result<Self, ProcessError> {
        let (_, filesystem) = prepare_argv(args, stdin);
        if !filesystem {
            return Ok(Self { _slot: None });
        }
        let directory = budget_directory().map_err(resource_error)?;
        Self::acquire_in(
            &directory,
            capacity().filesystem_scans,
            cancellation,
            timeout,
        )
    }

    fn acquire_in(
        directory: &Path,
        count: usize,
        cancellation: &CancellationToken,
        timeout: Option<Duration>,
    ) -> Result<Self, ProcessError> {
        std::fs::create_dir_all(directory).map_err(resource_error)?;
        let slots = (0..count)
            .map(|slot| open_slot(&directory.join(format!("slot-{slot}.lock"))))
            .collect::<io::Result<Vec<_>>>()
            .map_err(resource_error)?;
        Self::wait_for_slot(slots, cancellation, Instant::now(), timeout)
    }

    fn wait_for_slot(
        mut slots: Vec<File>,
        cancellation: &CancellationToken,
        started: Instant,
        timeout: Option<Duration>,
    ) -> Result<Self, ProcessError> {
        let poll = Duration::from_millis(25);
        loop {
            if let Some(reason) = cancellation.reason() {
                return Err(ProcessError::Cancelled { reason });
            }
            if let Some(timeout) = timeout {
                if started.elapsed() >= timeout {
                    return Err(ProcessError::Timeout { timeout });
                }
            }
            for index in 0..slots.len() {
                match slots[index].try_lock_exclusive() {
                    Ok(()) => {
                        return Ok(Self {
                            _slot: Some(slots.swap_remove(index)),
                        })
                    }
                    Err(error)
                        if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {}
                    Err(error) => return Err(resource_error(error)),
                }
            }
            let sleep = timeout.map_or(poll, |limit| {
                poll.min(limit.saturating_sub(started.elapsed()))
            });
            thread::sleep(sleep);
        }
    }
}

fn open_slot(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

fn prepare_argv(args: &mut Vec<OsString>, stdin: &StdinMode) -> (Vec<OsString>, bool) {
    let user = inspect(args);
    // An unreadable/invalid native config remains the native engine's error to report.
    // It cannot justify exempting an unproven stdin-only search.
    let config = config_args(&user);
    let mut combined = config.as_ref().cloned().unwrap_or_default();
    combined.extend_from_slice(args);
    let effective = inspect(&combined);
    if effective.light || effective.missing_value {
        return (Vec::new(), false);
    }
    let stdin_only = config.is_ok() && pure_stdin(&effective, stdin_readable(stdin));
    let cap = if stdin_only { 1 } else { capacity().threads };
    let threads = effective
        .threads
        .filter(|threads| *threads > 0)
        .unwrap_or(cap)
        .min(cap);
    let thread_argument = OsString::from(format!("--threads={threads}"));
    if let Ok(config) = config {
        if let Some(terminator) = inspect(&config).terminator {
            // A config-level `--` would turn an ordinary appended override into a
            // filename. Materialize that same config once, disable its second load,
            // and insert the override before its real terminator instead.
            let mut injected = vec![OsString::from("--no-config")];
            injected.extend_from_slice(&config[..terminator]);
            injected.push(thread_argument);
            injected.extend_from_slice(&config[terminator..]);
            let mut effective = injected.clone();
            effective.append(args);
            *args = effective;
            return (injected, !stdin_only);
        }
    }
    args.insert(
        user.terminator.unwrap_or(args.len()),
        thread_argument.clone(),
    );
    (vec![thread_argument], !stdin_only)
}

fn resource_error(source: io::Error) -> ProcessError {
    ProcessError::Io {
        operation: "acquire shared ripgrep resources",
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::CancellationKind;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn cpu_budget_separates_threads_from_scan_slots() {
        for (cpus, threads, filesystem_scans) in [
            (1, 1, 1),
            (2, 1, 1),
            (3, 1, 1),
            (4, 1, 1),
            (6, 1, 2),
            (8, 2, 1),
            (10, 2, 1),
            (12, 2, 2),
            (16, 2, 2),
        ] {
            let actual = capacity_for_cpus(cpus);
            assert_eq!(
                actual,
                Capacity {
                    threads,
                    filesystem_scans
                }
            );
            assert!(actual.threads * (actual.filesystem_scans + 1) <= (cpus / 2).max(2));
        }
    }

    #[test]
    fn options_respect_values_clusters_and_terminator() {
        for input in [
            vec!["-j", "1", "needle", "."],
            vec!["-j1", "needle", "."],
            vec!["--threads=1", "needle", "."],
            vec!["-nj1", "needle", "."],
        ] {
            assert_eq!(inspect(&args(&input)).threads, Some(1));
        }
        let parsed = inspect(&args(&["-e", "--threads=9", "-f--help", "--", "-j8"]));
        assert_eq!(parsed.threads, None);
        assert!(!parsed.light);
        assert_eq!(parsed.terminator, Some(3));
        assert_eq!(parsed.positional, args(&["-j8"]));
        assert_eq!(inspect(&args(&["-e", "--", "needle"])).terminator, None);
    }

    #[test]
    fn stdin_exemption_requires_only_stdin_content() {
        for input in [
            vec!["needle"],
            vec!["-e", "needle"],
            vec!["needle", "-"],
            vec!["-f", "patterns", "-"],
        ] {
            assert!(pure_stdin(&inspect(&args(&input)), true), "{input:?}");
        }
        for input in [
            vec!["needle", "."],
            vec!["--files"],
            vec!["-f", "-"],
            vec![],
        ] {
            assert!(!pure_stdin(&inspect(&args(&input)), true), "{input:?}");
        }
        assert!(!pure_stdin(&inspect(&args(&["needle"])), false));
    }

    #[test]
    fn effective_thread_cap_cannot_be_overridden() {
        for (input, expected) in [
            (vec!["--no-config", "needle", "."], capacity().threads),
            (
                vec!["--no-config", "--threads=0", "needle", "."],
                capacity().threads,
            ),
            (
                vec!["--no-config", "-j99", "needle", "."],
                capacity().threads,
            ),
            (vec!["--no-config", "-j", "1", "needle", "."], 1),
        ] {
            assert_eq!(
                RgResources::prepare_argv(&mut args(&input), &StdinMode::Null),
                vec![OsString::from(format!("--threads={expected}"))]
            );
        }
        for input in [
            vec!["--no-config", "-j", "0", "needle"],
            vec!["--no-config", "-nj99", "needle"],
            vec!["--no-config", "--threads=999", "needle"],
            vec!["--no-config", "-j1", "needle"],
            vec!["--no-config", "-e", "--threads=99", "--", "-"],
        ] {
            let mut argv = args(&input);
            let resources = RgResources::acquire(
                &mut argv,
                &StdinMode::Bytes(Vec::new()),
                &CancellationToken::new(),
                None,
            )
            .expect("stdin budget");
            assert!(resources._slot.is_none());
            assert_eq!(inspect(&argv).threads, Some(1), "{input:?}");
        }
        let mut help = args(&["--no-config", "--help"]);
        assert!(
            RgResources::acquire(&mut help, &StdinMode::Null, &CancellationToken::new(), None)
                .expect("help bypass")
                ._slot
                .is_none()
        );
        assert_eq!(help, args(&["--no-config", "--help"]));
    }

    #[test]
    fn slots_bound_wait_timeout_cancel_and_release() {
        let directory = tempfile::tempdir().expect("fixture directory");
        let token = CancellationToken::new();
        let first = RgResources::acquire_in(directory.path(), 2, &token, None).expect("first");
        let second = RgResources::acquire_in(directory.path(), 2, &token, None).expect("second");
        let estimate = RgResources::acquire_estimate_in(
            directory.path(),
            Instant::now() + Duration::from_secs(1),
        )
        .expect("the estimate slot is independent of both full scan slots");
        assert!(matches!(
            RgResources::acquire_estimate_in(
                directory.path(),
                Instant::now() + Duration::from_millis(30)
            ),
            Err(ProcessError::Timeout { .. })
        ));
        drop(estimate);
        let estimate = RgResources::acquire_estimate_in(
            directory.path(),
            Instant::now() + Duration::from_secs(1),
        )
        .expect("released estimate slot");
        assert!(matches!(
            RgResources::acquire_in(directory.path(), 2, &token, Some(Duration::from_millis(30))),
            Err(ProcessError::Timeout { .. })
        ));
        token.cancel(CancellationKind::External);
        assert!(matches!(
            RgResources::acquire_in(directory.path(), 2, &token, None),
            Err(ProcessError::Cancelled { .. })
        ));
        drop(first);
        let recovered = RgResources::acquire_in(
            directory.path(),
            2,
            &CancellationToken::new(),
            Some(Duration::from_millis(30)),
        )
        .expect("released slot");
        drop((second, recovered, estimate));
    }

    struct Children(Vec<std::process::Child>);

    impl Drop for Children {
        fn drop(&mut self) {
            for child in &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn wait_for(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "fixture did not reach {}",
                path.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn cross_process_cwd_sharing_stdin_bypass_and_forced_release() {
        use std::process::{Command, Stdio};
        let fixture = tempfile::tempdir().expect("profile fixture");
        let mut children = Children(Vec::new());
        let mut spawn = |name: &str, mode: &str| {
            let cwd = fixture.path().join(name);
            std::fs::create_dir(&cwd).expect("separate cwd");
            children.0.push(
                Command::new(std::env::current_exe().expect("test binary"))
                    .args([
                        "--exact",
                        "process::rg_resources::tests::resource_worker",
                        "--ignored",
                    ])
                    .env("USERPROFILE", fixture.path())
                    .env(
                        "SRCQ_RG_BUDGET_FIXTURE",
                        fixture.path().join(name).join("ready"),
                    )
                    .env("SRCQ_RG_BUDGET_MODE", mode)
                    .current_dir(cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("resource worker"),
            );
        };
        for slot in 0..capacity().filesystem_scans {
            let name = format!("holder-{slot}");
            spawn(&name, "filesystem");
            wait_for(&fixture.path().join(name).join("ready"));
        }
        spawn("waiter", "filesystem");
        spawn("stdin-one", "stdin");
        spawn("stdin-two", "stdin");
        spawn("help", "help");
        wait_for(&fixture.path().join("stdin-one/ready"));
        wait_for(&fixture.path().join("stdin-two/ready"));
        wait_for(&fixture.path().join("help/ready"));
        assert!(
            !fixture.path().join("waiter/ready").exists(),
            "filesystem allowance was exceeded"
        );
        // OS closes the lock even when Rust destructors do not run.
        children.0[0].kill().expect("force termination");
        children.0[0].wait().expect("reap holder");
        wait_for(&fixture.path().join("waiter/ready"));
    }

    #[test]
    #[ignore = "child fixture, invoked only by the isolated cross-process test"]
    fn resource_worker() {
        let Some(marker) = std::env::var_os("SRCQ_RG_BUDGET_FIXTURE") else {
            return;
        };
        let mode = std::env::var("SRCQ_RG_BUDGET_MODE").expect("worker mode");
        let mut argv = match mode.as_str() {
            "stdin" => args(&["--no-config", "needle"]),
            "help" => args(&["--no-config", "--help"]),
            _ => args(&["--no-config", "needle", "."]),
        };
        let _resources = RgResources::acquire(
            &mut argv,
            &StdinMode::Inherit,
            &CancellationToken::new(),
            Some(Duration::from_secs(15)),
        )
        .expect("worker acquired");
        std::fs::write(marker, b"acquired").expect("worker ready");
        thread::sleep(Duration::from_secs(20));
    }
}
