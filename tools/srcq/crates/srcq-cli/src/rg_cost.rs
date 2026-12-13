//! Bounded candidate counting plus recent rg history. The rough file-count
//! prediction is independent of the pattern and native early-exit options.
//! The machine-only cache is disposable; queries never depend on it being readable.
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use fs2::FileExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
pub(crate) use srcq_core::process::RG_SCAN_TIMEOUT as SCAN_TIMEOUT;
use srcq_core::process::{RgResources, RgTiming};

mod probe;

const MAX_CACHE_BYTES: u64 = 131_072;
const MAX_HISTORY: usize = 64;
const MAX_AGE_SECONDS: u64 = 5 * 60;
const PREFLIGHT_BUDGET: Duration = Duration::from_millis(10);
const ESTIMATE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ROOT_STAMPS: usize = 64;
const STARTUP_MS: u64 = 250;
const SEARCH_MS_PER_FILE: u64 = 4;
const LIST_MS_PER_FILE: u64 = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Estimate {
    Exempt,
    Unknown,
    TimedOut,
    ScopeLimited,
    Seconds(f64),
    ScopeSeconds(f64),
}

pub(crate) struct Plan {
    pub estimate: Estimate,
    observation: Option<Observation>,
}

struct Observation {
    key: String,
    scope: String,
    cache: PathBuf,
    files_mode: bool,
}

impl Plan {
    fn plain(estimate: Estimate) -> Self {
        Self {
            estimate,
            observation: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn record(&self, elapsed: Duration, native_exit: i32) {
        self.record_timing(
            RgTiming {
                queue: Duration::ZERO,
                scan: elapsed,
            },
            elapsed,
            native_exit,
        );
    }

    /// Only the supervised native run predicts scan cost. Other timings are diagnostics.
    pub(crate) fn record_timing(&self, timing: RgTiming, total: Duration, native_exit: i32) {
        if !matches!(native_exit, 0 | 1) {
            return;
        }
        let Some(observation) = &self.observation else {
            return;
        };
        if timing.scan.is_zero() {
            return;
        }
        let _ = save(observation, timing, total);
    }
}

pub(crate) fn preflight(engine: &Path, cwd: &Path, args: &[OsString]) -> Plan {
    let started = Instant::now();
    let deadline = started + ESTIMATE_TIMEOUT;
    let mut plan = preflight_at(engine, cwd, args, cache_directory());
    if plan.estimate == Estimate::Unknown && Instant::now() < deadline {
        plan.estimate = estimate_scope(cwd, args, started, deadline);
    }
    // History, estimate queueing and counting share the preflight deadline.
    if Instant::now() >= deadline {
        plan.estimate = Estimate::TimedOut;
    }
    plan
}

fn estimate_scope(cwd: &Path, args: &[OsString], started: Instant, deadline: Instant) -> Estimate {
    let Some((false, effective, roots, files_mode)) = RgResources::cost_input(args) else {
        return Estimate::Unknown;
    };
    let queued = Instant::now();
    let Ok(_permit) = RgResources::acquire_estimate(deadline) else {
        return Estimate::Unknown;
    };
    let estimate_queue_seconds = queued.elapsed().as_secs_f64();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Estimate::Unknown;
    }
    let scope = probe::probe(
        cwd,
        &effective,
        &roots,
        remaining,
        first_over_limit(files_mode),
    );
    let seconds = scope_seconds(&scope, files_mode);
    let preflight_seconds = started.elapsed().as_secs_f64();
    if Instant::now() < deadline {
        save_probe(
            &scope,
            files_mode,
            seconds,
            preflight_seconds,
            estimate_queue_seconds,
        );
    }
    if let Some(seconds) = seconds {
        Estimate::ScopeSeconds(seconds)
    } else if scope.directories > 0 && (scope.extended || scope.kind == probe::Kind::LowerBound) {
        Estimate::ScopeLimited
    } else {
        Estimate::Unknown
    }
}

fn millis_per_file(files_mode: bool) -> u64 {
    if files_mode {
        LIST_MS_PER_FILE
    } else {
        SEARCH_MS_PER_FILE
    }
}

fn first_over_limit(files_mode: bool) -> u64 {
    (SCAN_TIMEOUT.as_millis() as u64 - STARTUP_MS) / millis_per_file(files_mode) + 1
}

fn scope_seconds(scope: &probe::Probe, files_mode: bool) -> Option<f64> {
    // A partial count suffices only once it already exceeds the refusal budget.
    if scope.kind != probe::Kind::Exact
        && !(scope.kind == probe::Kind::LowerBound && scope.files >= first_over_limit(files_mode))
    {
        return None;
    }
    let millis = STARTUP_MS + scope.files * millis_per_file(files_mode);
    Some(Duration::from_millis(millis).as_secs_f64())
}

fn save_probe(
    scope: &probe::Probe,
    files_mode: bool,
    seconds: Option<f64>,
    preflight_seconds: f64,
    estimate_queue_seconds: f64,
) {
    let Some(cache) = cache_directory() else {
        return;
    };
    let result = (|| -> std::io::Result<()> {
        fs::create_dir_all(&cache)?;
        let kind = match scope.kind {
            probe::Kind::Exact => "exact",
            probe::Kind::LowerBound => "lower_bound",
            probe::Kind::Unknown => "unknown",
        };
        let value = json!({
            "schema": "srcq.rg-scope-probe/v3", "recorded": now(), "kind": kind,
            "extended": scope.extended,
            "observed": {"files": scope.files, "bytes": scope.bytes,
                "entries": scope.entries, "directories": scope.directories},
            "probe_seconds": scope.elapsed.as_secs_f64(), "estimated_seconds": seconds,
            "preflight_seconds": preflight_seconds,
            "estimate_queue_seconds": estimate_queue_seconds,
            "count_model": {"startup_ms": STARTUP_MS, "ms_per_file": millis_per_file(files_mode)},
        });
        let mut file = tempfile::NamedTempFile::new_in(&cache)?;
        file.write_all(&serde_json::to_vec(&value)?)?;
        file.persist(cache.join("last-probe.json"))
            .map_err(|e| e.error)?;
        Ok(())
    })();
    let _ = result;
}

fn preflight_at(engine: &Path, cwd: &Path, args: &[OsString], cache: Option<PathBuf>) -> Plan {
    let started = Instant::now();
    let Some((exempt, effective, paths, files_mode)) = RgResources::cost_input(args) else {
        return Plan::plain(Estimate::Unknown);
    };
    if exempt {
        return Plan::plain(Estimate::Exempt);
    }
    let Some(cache) = cache else {
        return Plan::plain(Estimate::Unknown);
    };
    let mut identity = Sha256::new();
    // Older samples included queueing and output work in the scan prediction.
    identity.update(b"srcq.rg-budget/v3");
    hash_path(&mut identity, engine);
    hash_path(&mut identity, cwd);
    if metadata_identity(&mut identity, engine).is_none() {
        return Plan::plain(Estimate::Unknown);
    }
    for arg in &effective {
        hash_os(&mut identity, arg);
    }
    // Different inherited thread capacities may have very different wall times.
    identity.update(
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .to_le_bytes(),
    );
    let key = format!("{:x}", identity.finalize());
    // Cheap root stamps invalidate known changes. They do not prove descendants
    // unchanged: a reused value remains a five-minute historical prediction.
    let mut root_hash = Sha256::new();
    for (index, path) in paths.iter().enumerate() {
        if index >= MAX_ROOT_STAMPS || started.elapsed() >= PREFLIGHT_BUDGET {
            root_hash.update(b"root-metadata-budget-exhausted");
            break;
        }
        let path = cwd.join(path);
        hash_path(&mut root_hash, &path);
        if metadata_identity(&mut root_hash, &path).is_none() {
            // Missing/inaccessible/reparse roots do not prevent recording a
            // completed native query. Their contents are simply not inventoried.
            root_hash.update(b"root-metadata-unavailable");
        }
    }
    let scope = format!("{:x}", root_hash.finalize());
    let observation = Observation {
        key,
        scope,
        cache,
        files_mode,
    };
    let history = if started.elapsed() < PREFLIGHT_BUDGET {
        read_history(&observation.cache)
    } else {
        Vec::new()
    };
    let estimate = if started.elapsed() < PREFLIGHT_BUDGET {
        history
            .into_iter()
            .find(|entry| valid_entry(entry, &observation, now()))
            .and_then(|entry| entry.get("seconds").and_then(Value::as_f64))
            .map_or(Estimate::Unknown, Estimate::Seconds)
    } else {
        Estimate::Unknown
    };
    Plan {
        estimate,
        observation: Some(observation),
    }
}

fn cache_directory() -> Option<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA")?;
    let root = PathBuf::from(root);
    root.is_absolute().then(|| root.join("srcq/rg-cost-v1"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn hash_os(hash: &mut Sha256, value: &std::ffi::OsStr) {
    use std::os::windows::ffi::OsStrExt;
    let words: Vec<u16> = value.encode_wide().collect();
    hash.update(words.len().to_le_bytes());
    for word in words {
        hash.update(word.to_le_bytes());
    }
}

fn hash_path(hash: &mut Sha256, path: &Path) {
    hash_os(hash, path.as_os_str());
}

fn metadata_identity(hash: &mut Sha256, path: &Path) -> Option<fs::Metadata> {
    let metadata = fs::symlink_metadata(path).ok()?;
    // Following links/reparse points could escape the measured scope or introduce cycles.
    use std::os::windows::fs::MetadataExt;
    if metadata.file_attributes() & 0x400 != 0 {
        return None;
    }
    hash.update(metadata.len().to_le_bytes());
    hash.update(metadata.last_write_time().to_le_bytes());
    hash.update(metadata.file_attributes().to_le_bytes());
    Some(metadata)
}

fn read_history(directory: &Path) -> Vec<Value> {
    let Ok(file) = File::open(directory.join("history.json")) else {
        return Vec::new();
    };
    if !file.metadata().is_ok_and(|m| m.len() <= MAX_CACHE_BYTES) {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file
        .take(MAX_CACHE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_CACHE_BYTES
    {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    if value.get("schema").and_then(Value::as_str) != Some("srcq.rg-cost/v1") {
        return Vec::new();
    }
    let Some(entries) = value.get("entries").and_then(Value::as_array) else {
        return Vec::new();
    };
    if entries.len() > MAX_HISTORY {
        return Vec::new();
    }
    entries.clone()
}

fn recent(entry: &Value, time: u64) -> bool {
    entry
        .get("recorded")
        .and_then(Value::as_u64)
        .is_some_and(|stamp| stamp <= time && time - stamp <= MAX_AGE_SECONDS)
        && entry
            .get("seconds")
            .and_then(Value::as_f64)
            .is_some_and(|seconds| seconds.is_finite() && seconds > 0.0)
}

fn valid_entry(entry: &Value, observation: &Observation, time: u64) -> bool {
    recent(entry, time)
        && entry.get("key").and_then(Value::as_str) == Some(observation.key.as_str())
        && entry.get("scope").and_then(Value::as_str) == Some(observation.scope.as_str())
        && entry.get("files_mode").and_then(Value::as_bool) == Some(observation.files_mode)
}

fn save(observation: &Observation, timing: RgTiming, total: Duration) -> std::io::Result<()> {
    fs::create_dir_all(&observation.cache)?;
    // Prediction never waits for another process. OS release also handles a crash.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(observation.cache.join("history.lock"))?;
    lock.try_lock_exclusive()?;
    let time = now();
    let mut entries = read_history(&observation.cache);
    entries.retain(|entry| {
        recent(entry, time)
            && entry.get("key").and_then(Value::as_str) != Some(observation.key.as_str())
    });
    entries.push(json!({
        "key": observation.key, "scope": observation.scope, "recorded": time,
        "seconds": timing.scan.as_secs_f64(),
        "queue_seconds": timing.queue.as_secs_f64(),
        "wrapper_seconds": total.saturating_sub(timing.queue).saturating_sub(timing.scan).as_secs_f64(),
        "files_mode": observation.files_mode,
    }));
    entries.sort_by_key(|entry| entry.get("recorded").and_then(Value::as_u64).unwrap_or(0));
    if entries.len() > MAX_HISTORY {
        entries.drain(..entries.len() - MAX_HISTORY);
    }
    let bytes = serde_json::to_vec(&json!({"schema": "srcq.rg-cost/v1", "entries": entries}))?;
    if bytes.len() as u64 > MAX_CACHE_BYTES {
        return Ok(());
    }
    let mut temporary = tempfile::NamedTempFile::new_in(&observation.cache)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(observation.cache.join("history.json"))
        .map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _temp: tempfile::TempDir,
        engine: PathBuf,
        root: PathBuf,
        cache: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("isolated fixture");
            let engine = temp.path().join("engine.exe");
            let root = temp.path().join("root");
            let cache = temp.path().join("history");
            fs::write(&engine, b"fixture engine identity").expect("engine metadata");
            fs::create_dir(&root).expect("query root");
            // Native ignore semantics remain entirely native; no fixture search
            // or recursive walk is needed to learn the same-query wall time.
            fs::write(root.join(".gitignore"), b"ignored/\n").expect("ignore fixture");
            Self {
                _temp: temp,
                engine,
                root,
                cache,
            }
        }

        fn plan(&self) -> Plan {
            preflight_at(
                &self.engine,
                &self.root,
                &["--no-config".into(), "needle".into(), ".".into()],
                Some(self.cache.clone()),
            )
        }

        fn write_history(&self, entries: Vec<Value>) {
            fs::create_dir_all(&self.cache).expect("cache fixture");
            fs::write(
                self.cache.join("history.json"),
                serde_json::to_vec(&json!({"schema": "srcq.rg-cost/v1", "entries": entries}))
                    .expect("JSON"),
            )
            .expect("history fixture");
        }
    }

    #[test]
    fn queue_and_output_time_do_not_predict_native_scan_cost() {
        let fixture = Fixture::new();
        fixture.plan().record_timing(
            RgTiming {
                queue: Duration::from_secs(59),
                scan: Duration::from_secs(2),
            },
            Duration::from_secs(72),
            0,
        );
        assert_eq!(fixture.plan().estimate, Estimate::Seconds(2.0));
        let history = read_history(&fixture.cache);
        assert_eq!(history[0]["queue_seconds"], 59.0);
        assert_eq!(history[0]["wrapper_seconds"], 11.0);
    }

    #[test]
    fn default_ignore_directory_learns_actual_threshold_seconds() {
        let fixture = Fixture::new();
        assert_eq!(fixture.plan().estimate, Estimate::Unknown);
        for seconds in [11, 61] {
            fixture.plan().record(Duration::from_secs(seconds), 0);
            assert_eq!(fixture.plan().estimate, Estimate::Seconds(seconds as f64));
        }
        // Native no-match is a complete measurement too.
        fixture.plan().record(Duration::from_secs(13), 1);
        assert_eq!(fixture.plan().estimate, Estimate::Seconds(13.0));
    }

    #[test]
    fn expired_corrupt_and_known_changed_scope_are_unknown() {
        let fixture = Fixture::new();
        fixture.plan().record(Duration::from_secs(11), 0);
        let mut entries = read_history(&fixture.cache);
        assert_eq!(entries.len(), 1);
        entries[0]["recorded"] = json!(now().saturating_sub(MAX_AGE_SECONDS + 1));
        fixture.write_history(entries);
        assert_eq!(fixture.plan().estimate, Estimate::Unknown);
        fs::write(fixture.cache.join("history.json"), b"invalid JSON").expect("corrupt fixture");
        assert_eq!(fixture.plan().estimate, Estimate::Unknown);

        // A stable path with a different explicit-file length is a directly
        // known scope change, independent of filesystem timestamp resolution.
        let path = fixture.root.join("file.txt");
        fs::write(&path, b"a").expect("source metadata fixture");
        let args = vec![
            OsString::from("--no-config"),
            "needle".into(),
            path.into_os_string(),
        ];
        let before = preflight_at(
            &fixture.engine,
            &fixture.root,
            &args,
            Some(fixture.cache.clone()),
        );
        before.record(Duration::from_secs(61), 0);
        fs::write(fixture.root.join("file.txt"), b"longer").expect("changed length");
        assert_eq!(
            preflight_at(
                &fixture.engine,
                &fixture.root,
                &args,
                Some(fixture.cache.clone())
            )
            .estimate,
            Estimate::Unknown
        );
    }

    #[test]
    fn native_errors_never_create_history() {
        let fixture = Fixture::new();
        for exit in [2, 124, 125, -1] {
            fixture.plan().record(Duration::from_secs(61), exit);
        }
        assert!(!fixture.cache.exists());
        assert_eq!(fixture.plan().estimate, Estimate::Unknown);
    }

    #[test]
    fn ttl_and_future_timestamps_are_bounded() {
        assert!(recent(&json!({"recorded": 1_000, "seconds": 11.0}), 1_300));
        assert!(!recent(&json!({"recorded": 1_000, "seconds": 11.0}), 1_301));
        assert!(!recent(&json!({"recorded": 1_001, "seconds": 11.0}), 1_000));
        assert!(!recent(&json!({"recorded": 1_000, "seconds": 0.0}), 1_000));
    }

    #[test]
    fn cache_caps_reject_oversize_and_bound_successful_writes() {
        let fixture = Fixture::new();
        let entries: Vec<Value> = (0..MAX_HISTORY)
            .map(|index| {
                json!({
                    "key": format!("old-{index}"), "scope": "old", "recorded": now(),
                    "seconds": 11.0, "files_mode": false
                })
            })
            .collect();
        fixture.write_history(entries.clone());
        fixture.plan().record(Duration::from_secs(61), 0);
        assert_eq!(read_history(&fixture.cache).len(), MAX_HISTORY);
        assert!(
            fs::metadata(fixture.cache.join("history.json"))
                .expect("history size")
                .len()
                <= MAX_CACHE_BYTES
        );
        let mut too_many = entries;
        too_many.push(json!({"extra": true}));
        fixture.write_history(too_many);
        assert!(read_history(&fixture.cache).is_empty());
        assert_eq!(fixture.plan().estimate, Estimate::Unknown);
        fs::write(
            fixture.cache.join("history.json"),
            vec![b' '; MAX_CACHE_BYTES as usize + 1],
        )
        .expect("oversize fixture");
        assert!(read_history(&fixture.cache).is_empty());
        assert_eq!(fixture.plan().estimate, Estimate::Unknown);
    }

    #[test]
    fn busy_writer_lock_is_best_effort() {
        let fixture = Fixture::new();
        let plan = fixture.plan();
        fs::create_dir_all(&fixture.cache).expect("lock fixture");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(fixture.cache.join("history.lock"))
            .expect("lock file");
        lock.lock_exclusive().expect("hold writer lock");
        plan.record(Duration::from_secs(61), 0);
        assert!(!fixture.cache.join("history.json").exists());
        assert_eq!(fixture.plan().estimate, Estimate::Unknown);
    }

    #[test]
    fn unknown_scope_cannot_supply_a_count_based_cost() {
        let scope = probe::Probe {
            kind: probe::Kind::Unknown,
            files: first_over_limit(false),
            bytes: 100_000,
            entries: 110,
            directories: 10,
            elapsed: Duration::from_millis(10),
            extended: false,
        };
        assert_eq!(scope_seconds(&scope, false), None);
    }

    #[test]
    fn count_only_prediction_prices_exact_scope_and_stops_on_sufficient_lower_bound() {
        let mut scope = probe::Probe {
            kind: probe::Kind::LowerBound,
            files: 100,
            bytes: 100_000,
            entries: 110,
            directories: 10,
            elapsed: Duration::from_millis(10),
            extended: false,
        };
        assert_eq!(scope_seconds(&scope, true), None);
        assert_eq!(scope_seconds(&scope, false), None);
        scope.files = first_over_limit(false) - 1;
        assert_eq!(scope_seconds(&scope, false), None);
        scope.files += 1;
        assert!(scope_seconds(&scope, false).expect("sufficient count") > 60.0);
        scope.kind = probe::Kind::Exact;
        scope.files = 100;
        assert_eq!(scope_seconds(&scope, true), Some(0.35));
        assert_eq!(scope_seconds(&scope, false), Some(0.65));
    }
}
