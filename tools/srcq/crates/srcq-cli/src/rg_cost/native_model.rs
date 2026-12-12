//! Bounded actual-query calibration. The caller already owns the estimate
//! slot. These samples are additional work, never part of the real query time.
use std::{
    ffi::OsString,
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::probe::{Group, Kind, Probe};
use serde_json::{json, Value};
use srcq_core::process::{self, ProcessRequest, RgResources};

const BUDGET: Duration = Duration::from_millis(250);
const POLL: Duration = Duration::from_millis(10);
const MAX_LOGICAL_BYTES: u64 = 1024 * 1024;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_FILES: usize = 128;
const UNSUITABLE: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000;

pub(super) struct Model {
    pub process_overhead_seconds: f64,
    pub calibration_seconds: f64,
    pub diagnostic: Value,
    fixed_seconds: f64,
    file_seconds: f64,
    average_searched_bytes: f64,
    exact_scope: Option<(u64, u64)>,
}

pub(super) struct Calibration {
    pub model: Option<Model>,
    pub diagnostic: Value,
}

impl Model {
    /// Native fixed cost plus variable work, excluding wrapper/process overhead.
    /// File and byte ratios are alternatives, not additive independent rates.
    pub(super) fn predict(&self, files: u64, bytes: u64) -> Option<f64> {
        if let Some(expected) = self.exact_scope {
            return (expected == (files, bytes)).then_some(self.fixed_seconds);
        }
        let work = (files as f64).max(bytes as f64 / self.average_searched_bytes);
        let seconds = self.fixed_seconds + self.file_seconds * work;
        (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
    }
}

struct Observation {
    files: u64,
    bytes: u64,
    native_seconds: f64,
    wall_seconds: f64,
}

#[derive(Clone, Copy)]
struct CalibrationWindow {
    started: Instant,
    deadline: Instant,
}

impl CalibrationWindow {
    fn expired(self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// Two native executions at most, sharing one 250 ms soft wall budget and one
/// 1 MiB logical-input budget (the small batch's repeated bytes count twice).
/// Failure also consumes calibration time: callers must time this invocation
/// even when no model is produced, so unsuccessful calibration is never hidden.
/// The budget includes metadata, process startup, output-pump joins and parsing
/// in the observed wall clock. It is soft: synchronous OS calls and pump joins
/// are not independently preemptible by the runner's child-supervision timeout.
pub(super) fn measure(
    engine: &Path,
    cwd: &Path,
    effective: &[OsString],
    scope: &Probe,
    deadline: Instant,
) -> Calibration {
    let started = Instant::now();
    let window = CalibrationWindow {
        started,
        deadline: (started + BUDGET).min(deadline),
    };
    let mut diagnostic = json!({
        "schema": "srcq.rg-native-calibration/v1", "cache_hit": false,
        "stage": "selection", "candidate_count": scope.samples.len().min(MAX_FILES),
        "selected_count": 0, "selected_logical_bytes": 0,
        "logical_input_bytes_including_repeated_small_batch": 0,
        "small": null, "large": null
    });
    let mut model = measure_inner(engine, cwd, effective, scope, window, &mut diagnostic);
    if window.expired() {
        if let Some(completed) = model.as_ref() {
            diagnostic["fit"] = completed.diagnostic.clone();
        }
        model = None;
    }
    let seconds = started.elapsed().as_secs_f64();
    diagnostic["calibration_seconds"] = json!(seconds);
    diagnostic["status"] = json!(if model.is_some() {
        "complete"
    } else {
        "unknown"
    });
    if window.expired() && model.is_none() {
        diagnostic["last_stage"] = diagnostic["stage"].clone();
        diagnostic["stage"] = json!("budget");
    }
    if let Some(model) = model.as_mut() {
        model.calibration_seconds = seconds;
        model.diagnostic["calibration_seconds"] = json!(seconds);
        diagnostic["stage"] = json!("complete");
        diagnostic["fit"] = model.diagnostic.clone();
    }
    Calibration { model, diagnostic }
}

fn measure_inner(
    engine: &Path,
    cwd: &Path,
    effective: &[OsString],
    scope: &Probe,
    window: CalibrationWindow,
    report: &mut Value,
) -> Option<Model> {
    if window.expired() {
        return None;
    }
    if scope.kind == Kind::Unknown {
        report["stage"] = json!("scope");
        return None;
    }
    // Validate query support before any candidate metadata work. An empty path
    // list only constructs argv; it never launches a default-cwd native query.
    report["stage"] = json!("argv");
    RgResources::cost_sample_argv(effective, &[])?;
    if scope.kind == Kind::Exact && scope.bytes <= MAX_LOGICAL_BYTES && scope.files > 0 {
        report["mode"] = json!("direct_same_scope_full_read");
        report["stage"] = json!("scope_roots");
        let (_, _, roots, _) = RgResources::cost_input(effective)?;
        let roots: Vec<PathBuf> = roots.iter().map(|path| cwd.join(path)).collect();
        report["selected_count"] = json!(scope.files);
        report["selected_logical_bytes"] = json!(scope.bytes);
        report["logical_input_bytes_including_repeated_small_batch"] = json!(scope.bytes);
        report["stage"] = json!("direct");
        let observed = execute(
            engine,
            cwd,
            effective,
            &roots,
            window,
            Some((scope.files, scope.bytes)),
            &mut report["direct"],
        )?;
        return single_model(
            &observed,
            window.started,
            Some((scope.files, scope.bytes)),
            scope,
            "direct_same_scope_full_read",
            report,
        );
    }
    let eligible: Vec<&Group> = scope
        .groups
        .iter()
        .filter(|g| g.files > 0 && g.bytes > 0 && g.bytes <= MAX_LOGICAL_BYTES)
        .collect();
    let all_groups: Vec<&Group> = scope
        .groups
        .iter()
        .filter(|g| g.files > 0 && g.bytes > 0)
        .collect();
    let representative_eligible = if all_groups.is_empty() {
        false
    } else {
        let (most_files, highest_mean) = representative(&all_groups);
        eligible
            .iter()
            .any(|group| group.path == most_files.path || group.path == highest_mean.path)
    };
    let groups_safe = subdirectory_groups_safe(effective);
    if !groups_safe {
        report["directory_group_fallback_reason"] =
            json!("root_rebase_changes_depth_or_parent_ignore");
    }
    if groups_safe && !eligible.is_empty() && representative_eligible {
        return measure_groups(engine, cwd, effective, scope, &eligible, window, report);
    }
    report["mode"] = json!("explicit_file_fallback");
    let paths = &scope.samples;
    report["stage"] = json!("selection");
    report["argv_limited_candidates"] = json!(0);
    let mut selected = Vec::new();
    let mut lengths = Vec::new();
    let mut logical_bytes = 0u64;
    for path in paths.iter().take(MAX_FILES) {
        if window.expired() {
            return None;
        }
        if selected.contains(path) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(path) else {
            continue;
        };
        if !metadata.is_file()
            || metadata.file_attributes() & UNSUITABLE != 0
            || metadata.len() > MAX_FILE_BYTES
        {
            continue;
        }
        // Reserve enough headroom for repeating at least one small-batch file.
        let prospective = logical_bytes.checked_add(metadata.len())?;
        let first_bytes = lengths.first().copied().unwrap_or(metadata.len());
        if prospective.checked_add(first_bytes)? > MAX_LOGICAL_BYTES {
            continue;
        }
        selected.push(path.clone());
        // A long Windows command line reduces the batch rather than discarding
        // every otherwise useful candidate. Later shorter paths can still fit.
        if RgResources::cost_sample_argv(effective, &selected).is_none() {
            selected.pop();
            let limited = report["argv_limited_candidates"].as_u64().unwrap_or(0);
            report["argv_limited_candidates"] = json!(limited + 1);
            continue;
        }
        logical_bytes = prospective;
        lengths.push(metadata.len());
        report["selected_count"] = json!(selected.len());
        report["selected_logical_bytes"] = json!(logical_bytes);
    }
    // Account for the actual quarter batch, trimming the large batch if needed.
    while selected.len() >= 4 {
        let small_count = (selected.len() / 4).max(1);
        let repeated = lengths.iter().take(small_count).sum::<u64>();
        if logical_bytes.checked_add(repeated)? <= MAX_LOGICAL_BYTES {
            break;
        }
        logical_bytes -= lengths.pop()?;
        selected.pop();
        report["selected_count"] = json!(selected.len());
        report["selected_logical_bytes"] = json!(logical_bytes);
    }
    if selected.len() < 4 {
        return None;
    }
    let small_count = (selected.len() / 4).max(1);
    report["logical_input_bytes_including_repeated_small_batch"] =
        json!(logical_bytes + lengths.iter().take(small_count).sum::<u64>());
    report["stage"] = json!("small");
    let small = execute(
        engine,
        cwd,
        effective,
        &selected[..small_count],
        window,
        Some((small_count as u64, lengths.iter().take(small_count).sum())),
        &mut report["small"],
    )?;
    // Recheck cheap identities before the second execution. The native process
    // opens paths itself; concurrent replacement remains a documented TOCTOU
    // limitation, not a claim that arbitrary native opens are reparse-safe.
    report["stage"] = json!("metadata_recheck");
    for (path, length) in selected.iter().zip(&lengths) {
        if window.expired() {
            return None;
        }
        let metadata = fs::symlink_metadata(path).ok()?;
        if !metadata.is_file()
            || metadata.file_attributes() & UNSUITABLE != 0
            || metadata.len() != *length
        {
            return None;
        }
    }
    report["stage"] = json!("large");
    let large = execute(
        engine,
        cwd,
        effective,
        &selected,
        window,
        Some((selected.len() as u64, logical_bytes)),
        &mut report["large"],
    )?;
    report["stage"] = json!("budget");
    if window.expired() || small.bytes.checked_add(large.bytes)? > MAX_LOGICAL_BYTES {
        return None;
    }
    report["stage"] = json!("fit");
    let fitted = fit_candidate(&small, &large)?;
    report["fit"] = fit_diagnostic(&fitted);
    if fitted.normalized_l2_residual > 0.15 {
        return None;
    }
    let (fixed_seconds, file_seconds, average_searched_bytes) = (
        fitted.fixed_seconds,
        fitted.file_seconds,
        fitted.average_searched_bytes,
    );
    // For two observations the median is their midpoint. Negative overhead
    // contradicts the timer ordering and invalidates calibration.
    let small_overhead = small.wall_seconds - small.native_seconds;
    let large_overhead = large.wall_seconds - large.native_seconds;
    if small_overhead < 0.0 || large_overhead < 0.0 {
        return None;
    }
    let process_overhead_seconds = (small_overhead + large_overhead) / 2.0;
    let calibration_seconds = window.started.elapsed().as_secs_f64();
    Some(Model {
        process_overhead_seconds,
        calibration_seconds,
        fixed_seconds,
        file_seconds,
        average_searched_bytes,
        exact_scope: None,
        diagnostic: json!({
            "schema": "srcq.rg-native-model/v1", "cache_hit": false,
            "calibration_seconds": calibration_seconds,
            "process_overhead_seconds": process_overhead_seconds,
            "native_fixed_seconds": fixed_seconds, "native_file_seconds": file_seconds,
            "average_searched_bytes": average_searched_bytes,
            "scale": "max(target_files,target_logical_bytes/large_average_searched_bytes)",
            "summary_clock": "summary.data.elapsed_total",
            "noise_guard": "native_delta_above_10_percent_of_small_native_time_and_normalized_l2_residual_at_most_15_percent",
            "constraint_fit": fit_diagnostic(&fitted),
            "logical_input_bytes_including_repeated_small_batch": logical_bytes + lengths.iter().take(small_count).sum::<u64>(),
            "small": diagnostic(&small), "large": diagnostic(&large),
            "limitations": ["two_point_model", "shared_warm_cache", "unmeasured_load_and_content_variation", "native_path_open_race"]
        }),
    })
}

fn group_counts(groups: &[&Group]) -> Option<(u64, u64)> {
    groups
        .iter()
        .try_fold((0u64, 0u64), |(files, bytes), group| {
            Some((
                files.checked_add(group.files)?,
                bytes.checked_add(group.bytes)?,
            ))
        })
}

fn representative<'a>(groups: &[&'a Group]) -> (&'a Group, &'a Group) {
    let files = *groups
        .iter()
        .max_by_key(|g| g.files)
        .expect("nonempty eligible groups");
    let mean = *groups
        .iter()
        .max_by(|a, b| {
            ((a.bytes as u128) * b.files as u128).cmp(&((b.bytes as u128) * a.files as u128))
        })
        .expect("nonempty eligible groups");
    (files, mean)
}

fn measure_groups(
    engine: &Path,
    cwd: &Path,
    effective: &[OsString],
    scope: &Probe,
    eligible: &[&Group],
    window: CalibrationWindow,
    report: &mut Value,
) -> Option<Model> {
    let (most_files, highest_mean) = representative(eligible);
    let dominant = if most_files.bytes >= highest_mean.bytes {
        most_files
    } else {
        highest_mean
    };
    let mut large = vec![most_files];
    if highest_mean.path != most_files.path {
        large.push(highest_mean);
    }
    let mut candidates = eligible.to_vec();
    candidates.sort_by_key(|group| group.bytes);
    // Keep both extremes when they and the repeated small batch fit. Otherwise
    // calibrate the larger-byte extreme once rather than silently dropping it.
    let mut pair_possible = group_counts(&large)?
        .1
        .checked_add(large.iter().map(|g| g.bytes).min()?)?
        <= MAX_LOGICAL_BYTES;
    if pair_possible {
        for group in candidates {
            if window.expired() {
                return None;
            }
            if large.iter().any(|g| g.path == group.path) {
                continue;
            }
            let sum = group_counts(&large)?.1.checked_add(group.bytes)?;
            let repeated = large.iter().map(|g| g.bytes).min()?.min(group.bytes);
            if sum.checked_add(repeated)? > MAX_LOGICAL_BYTES {
                continue;
            }
            large.push(group);
            let paths: Vec<_> = large.iter().map(|g| g.path.clone()).collect();
            if RgResources::cost_sample_argv(effective, &paths).is_none() {
                large.pop();
            }
        }
    }
    let small = *large.iter().min_by_key(|g| g.bytes)?;
    let large_counts = group_counts(&large)?;
    pair_possible &= large.len() >= 2 && large_counts.0 >= small.files.checked_mul(2)?;
    let paths: Vec<_> = large.iter().map(|g| g.path.clone()).collect();
    pair_possible &= RgResources::cost_sample_argv(effective, &paths).is_some();
    if !pair_possible {
        report["mode"] = json!("complete_directory_single_point");
        report["stage"] = json!("single_group");
        report["selected_count"] = json!(dominant.files);
        report["selected_logical_bytes"] = json!(dominant.bytes);
        report["logical_input_bytes_including_repeated_small_batch"] = json!(dominant.bytes);
        let observed = execute(
            engine,
            cwd,
            effective,
            std::slice::from_ref(&dominant.path),
            window,
            Some((dominant.files, dominant.bytes)),
            &mut report["single"],
        )?;
        return single_model(
            &observed,
            window.started,
            None,
            scope,
            "complete_directory_single_point",
            report,
        );
    }
    report["mode"] = json!("complete_directory_two_point");
    report["selected_count"] = json!(large_counts.0);
    report["selected_logical_bytes"] = json!(large_counts.1);
    report["logical_input_bytes_including_repeated_small_batch"] =
        json!(large_counts.1 + small.bytes);
    report["stage"] = json!("small");
    let small_observed = execute(
        engine,
        cwd,
        effective,
        std::slice::from_ref(&small.path),
        window,
        Some((small.files, small.bytes)),
        &mut report["small"],
    )?;
    report["stage"] = json!("large");
    let large_observed = execute(
        engine,
        cwd,
        effective,
        &paths,
        window,
        Some(large_counts),
        &mut report["large"],
    )?;
    report["stage"] = json!("fit");
    let fitted = fit_candidate(&small_observed, &large_observed)?;
    report["fit"] = fit_diagnostic(&fitted);
    if fitted.normalized_l2_residual > 0.15 {
        return None;
    }
    let overhead = ((small_observed.wall_seconds - small_observed.native_seconds)
        + (large_observed.wall_seconds - large_observed.native_seconds))
        / 2.0;
    if small_observed.wall_seconds < small_observed.native_seconds
        || large_observed.wall_seconds < large_observed.native_seconds
    {
        return None;
    }
    Some(Model {
        fixed_seconds: fitted.fixed_seconds,
        file_seconds: fitted.file_seconds,
        average_searched_bytes: fitted.average_searched_bytes,
        exact_scope: None,
        process_overhead_seconds: overhead,
        calibration_seconds: window.started.elapsed().as_secs_f64(),
        diagnostic: json!({"mode": "complete_directory_two_point", "cache_hit": false,
            "constraint_fit": fit_diagnostic(&fitted), "native_fixed_seconds": fitted.fixed_seconds,
            "native_file_seconds": fitted.file_seconds, "average_searched_bytes": fitted.average_searched_bytes,
            "small": diagnostic(&small_observed), "large": diagnostic(&large_observed),
            "limitations": ["directory_root_count_still_differs", "two_point_model", "unobserved_content_variation"]}),
    })
}

fn single_model(
    observed: &Observation,
    started: Instant,
    exact_scope: Option<(u64, u64)>,
    scope: &Probe,
    mode: &str,
    report: &mut Value,
) -> Option<Model> {
    if observed.files == 0 || observed.bytes == 0 || observed.wall_seconds < observed.native_seconds
    {
        return None;
    }
    let direct = exact_scope.is_some();
    let diagnostic = json!({"mode": mode, "cache_hit": false,
        "summary": diagnostic(observed), "full_scope_was_read": direct,
        "same_scope_only": exact_scope, "observed_file_scale": scope.files as f64 / observed.files as f64,
        "observed_byte_scale": scope.bytes as f64 / observed.bytes as f64,
        "scale": "max(target_files/sample_searches,target_logical_bytes/sample_bytes_searched)",
        "limitations": if direct { vec!["next_execution_can_have_different_cache_and_load"] }
            else { vec!["single_point_no_fixed_variable_separation", "unobserved_content_variation", "file_and_byte_ratios_are_alternative_scales"] }
    });
    report["fit"] = diagnostic.clone();
    Some(Model {
        fixed_seconds: if direct { observed.native_seconds } else { 0.0 },
        file_seconds: if direct {
            0.0
        } else {
            observed.native_seconds / observed.files as f64
        },
        average_searched_bytes: observed.bytes as f64 / observed.files as f64,
        exact_scope,
        process_overhead_seconds: observed.wall_seconds - observed.native_seconds,
        calibration_seconds: started.elapsed().as_secs_f64(),
        diagnostic,
    })
}

fn execute(
    engine: &Path,
    cwd: &Path,
    effective: &[OsString],
    paths: &[PathBuf],
    window: CalibrationWindow,
    expected: Option<(u64, u64)>,
    report: &mut Value,
) -> Option<Observation> {
    *report = json!({"stage": "argv", "submitted_files": paths.len()});
    let args = RgResources::cost_sample_argv(effective, paths)?;
    report["stage"] = json!("budget");
    let remaining = window
        .deadline
        .checked_duration_since(Instant::now())?
        .checked_sub(POLL)?;
    if remaining.is_zero() {
        return None;
    }
    let mut request = ProcessRequest::new(engine, cwd);
    request.args = args;
    request.timeout = Some(remaining);
    request.poll_interval = POLL;
    request.grace_period = POLL;
    request.max_stdout_bytes = Some(256 * 1024);
    request.max_stderr_bytes = Some(32 * 1024);
    request.forward_stderr = false;
    report["stage"] = json!("process");
    let wall = Instant::now();
    let outcome = match process::run(request) {
        Ok(outcome) => outcome,
        Err(error) => {
            report["wall_seconds"] = json!(wall.elapsed().as_secs_f64());
            report["failure"] = json!(match error {
                process::ProcessError::Timeout { .. } => "timeout",
                process::ProcessError::Cancelled { .. } => "cancelled",
                _ => "process_error",
            });
            return None;
        }
    };
    let wall_seconds = wall.elapsed().as_secs_f64();
    report["wall_seconds"] = json!(wall_seconds);
    report["native_exit"] = json!(outcome.native_status.code());
    report["cancelled"] = json!(outcome.cancellation.is_some());
    report["stdout_bytes"] = json!(outcome.output.stdout_bytes);
    report["stderr_bytes"] = json!(outcome.output.stderr_bytes);
    if outcome.cancellation.is_some()
        || !matches!(outcome.native_status.code(), Some(0 | 1))
        || outcome.output.stderr_bytes != 0
    {
        return None;
    }
    report["stage"] = json!("summary");
    let observation = parse_summary(&outcome.output.read_stdout().ok()?, wall_seconds)?;
    report["summary"] = diagnostic(&observation);
    if window.expired() {
        report["failure"] = json!("budget");
        return None;
    }
    // Early-exit/skipped input must not masquerade as the selected batch size.
    if let Some(reason) =
        expected.and_then(|counts| summary_mismatch(observation.files, observation.bytes, counts))
    {
        report["expected"] = json!(expected);
        report["failure"] = json!(reason);
        return None;
    }
    report["stage"] = json!("complete");
    Some(observation)
}

fn subdirectory_groups_safe(effective: &[OsString]) -> bool {
    // Re-rooting a child changes depth and parent-ignore interpretation. This
    // intentionally does not parse option values: a false positive only selects
    // the already-chosen explicit-file fallback. Direct original roots are
    // handled before this check and retain native scope semantics.
    !effective.iter().filter_map(|arg| arg.to_str()).any(|arg| {
        arg == "--max-depth"
            || arg.starts_with("--max-depth=")
            || arg == "--no-ignore-parent"
            || arg.starts_with("--no-ignore-parent=")
    })
}

fn summary_mismatch(files: u64, bytes: u64, expected: (u64, u64)) -> Option<&'static str> {
    if files != expected.0 {
        return Some("scope_search_count_mismatch");
    }
    // Also enforced for both explicit-file batches before fitting. A binary
    // early stop or encoding conversion cannot calibrate logical-byte scaling.
    if bytes != expected.1 {
        return Some("logical_bytes_searched_mismatch");
    }
    None
}

fn parse_summary(bytes: &[u8], wall_seconds: f64) -> Option<Observation> {
    let mut result = None;
    for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let event: Value = serde_json::from_slice(line).ok()?;
        if event.get("type")?.as_str()? != "summary" {
            continue;
        }
        if result.is_some() {
            return None;
        }
        let data = event.get("data")?;
        let elapsed = data.get("elapsed_total")?;
        let nanos = elapsed.get("nanos")?.as_u64()?;
        if nanos >= 1_000_000_000 {
            return None;
        }
        let native_seconds = elapsed.get("secs")?.as_u64()? as f64 + nanos as f64 / 1e9;
        let stats = data.get("stats")?;
        if !native_seconds.is_finite() || native_seconds <= 0.0 || !wall_seconds.is_finite() {
            return None;
        }
        result = Some(Observation {
            files: stats.get("searches")?.as_u64()?,
            bytes: stats.get("bytes_searched")?.as_u64()?,
            native_seconds,
            wall_seconds,
        });
    }
    result
}

struct Fit {
    fixed_seconds: f64,
    file_seconds: f64,
    average_searched_bytes: f64,
    active_constraint: &'static str,
    normalized_l2_residual: f64,
}

fn fit_candidate(small: &Observation, large: &Observation) -> Option<Fit> {
    if small.files == 0
        || large.files < small.files.checked_mul(2)?
        || large.bytes == 0
        || small.native_seconds <= 0.0
        || large.native_seconds <= 0.0
    {
        return None;
    }
    let average_bytes = large.bytes as f64 / large.files as f64;
    let small_work = (small.files as f64).max(small.bytes as f64 / average_bytes);
    let large_work = large.files as f64;
    let time_delta = large.native_seconds - small.native_seconds;
    // Reject nonpositive slope and insufficient timing separation before NNLS.
    if large_work <= small_work || time_delta <= 1e-9 || time_delta <= small.native_seconds * 0.1 {
        return None;
    }
    let mut slope = time_delta / (large_work - small_work);
    let mut fixed = small.native_seconds - slope * small_work;
    if !slope.is_finite() || slope <= 0.0 || !fixed.is_finite() {
        return None;
    }
    let active_constraint = if fixed < 0.0 {
        // Solve the constrained least-squares boundary a=0 afresh. Merely
        // clamping the free intercept would retain the wrong variable slope.
        slope = (small_work * small.native_seconds + large_work * large.native_seconds)
            / (small_work * small_work + large_work * large_work);
        fixed = 0.0;
        "fixed_zero"
    } else {
        "none"
    };
    if !slope.is_finite() || slope <= 0.0 {
        return None;
    }
    // Normalize each point before taking L2/RMS so the larger batch cannot
    // conceal a large relative error in the small-batch observation.
    let small_relative = (fixed + slope * small_work - small.native_seconds) / small.native_seconds;
    let large_relative = (fixed + slope * large_work - large.native_seconds) / large.native_seconds;
    let residual =
        ((small_relative * small_relative + large_relative * large_relative) / 2.0).sqrt();
    if !residual.is_finite() {
        return None;
    }
    Some(Fit {
        fixed_seconds: fixed,
        file_seconds: slope,
        average_searched_bytes: average_bytes,
        active_constraint,
        normalized_l2_residual: residual,
    })
}

fn fit_diagnostic(fit: &Fit) -> Value {
    json!({"active_constraint": fit.active_constraint,
        "normalized_l2_residual": fit.normalized_l2_residual,
        "residual_definition": "sqrt(mean(((prediction-observed)/observed)^2))",
        "maximum_residual": 0.15})
}

#[cfg(test)]
fn fit(small: &Observation, large: &Observation) -> Option<(f64, f64, f64)> {
    let fitted = fit_candidate(small, large)?;
    (fitted.normalized_l2_residual <= 0.15).then_some((
        fitted.fixed_seconds,
        fitted.file_seconds,
        fitted.average_searched_bytes,
    ))
}

fn diagnostic(observation: &Observation) -> Value {
    json!({ "searches": observation.files, "bytes_searched": observation.bytes,
        "native_seconds": observation.native_seconds, "wall_seconds": observation.wall_seconds })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_sensitive_scope_flags_disable_child_directory_groups() {
        for args in [
            vec!["--max-depth", "2"],
            vec!["--max-depth=2"],
            vec!["--no-ignore-parent"],
            vec!["-e", "--max-depth"],
        ] {
            let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
            assert!(!subdirectory_groups_safe(&args));
        }
        assert!(subdirectory_groups_safe(&[
            "--text".into(),
            "--glob".into(),
            "*.rs".into()
        ]));
    }

    #[test]
    fn batch_summary_requires_exact_metadata_logical_bytes_before_fit() {
        assert_eq!(summary_mismatch(4, 200, (4, 200)), None);
        assert_eq!(
            summary_mismatch(4, 100, (4, 200)),
            Some("logical_bytes_searched_mismatch")
        );
        assert_eq!(
            summary_mismatch(4, 300, (4, 200)),
            Some("logical_bytes_searched_mismatch")
        );
        assert_eq!(
            summary_mismatch(3, 200, (4, 200)),
            Some("scope_search_count_mismatch")
        );
    }

    fn scope(files: u64, bytes: u64) -> Probe {
        Probe {
            kind: Kind::Exact,
            files,
            bytes,
            entries: files,
            directories: 1,
            samples: Vec::new(),
            estimated: None,
            sampling: None,
            groups: Vec::new(),
            elapsed: Duration::ZERO,
            extended: false,
        }
    }

    fn observation(files: u64, bytes: u64, native_seconds: f64) -> Observation {
        Observation {
            files,
            bytes,
            native_seconds,
            wall_seconds: native_seconds + 0.02,
        }
    }

    #[test]
    fn summary_uses_total_elapsed_instead_of_accumulated_search_elapsed() {
        let events = [
            json!({"type": "end", "data": {"stats": {"elapsed": {"secs": 800, "nanos": 0}}}}),
            json!({"type": "summary", "data": {
                "elapsed_total": {"secs": 0, "nanos": 12_000_000},
                "stats": {"elapsed": {"secs": 999, "nanos": 0},
                    "searches": 4, "bytes_searched": 1000}
            }}),
        ];
        let mut bytes = Vec::new();
        for event in events {
            bytes.extend(serde_json::to_vec(&event).expect("event"));
            bytes.push(b'\n');
        }
        let result = parse_summary(&bytes, 0.04).expect("valid total clock");
        assert!((result.native_seconds - 0.012).abs() < 1e-12);
        assert_eq!((result.files, result.bytes), (4, 1000));
        assert_eq!(result.wall_seconds, 0.04);
    }

    #[test]
    fn two_batches_fit_a_positive_fixed_cost_and_predict_both_work_scales() {
        let (fixed_seconds, file_seconds, average_searched_bytes) =
            fit(&observation(2, 200, 0.014), &observation(8, 800, 0.026))
                .expect("two separated valid points");
        assert!((fixed_seconds - 0.01).abs() < 1e-12);
        assert!((file_seconds - 0.002).abs() < 1e-12);
        let model = Model {
            fixed_seconds,
            file_seconds,
            average_searched_bytes,
            process_overhead_seconds: 0.02,
            calibration_seconds: 0.08,
            diagnostic: Value::Null,
            exact_scope: None,
        };
        assert!((model.predict(20, 2000).expect("file-scaled prediction") - 0.05).abs() < 1e-12);
        assert!((model.predict(20, 4000).expect("byte-scaled prediction") - 0.09).abs() < 1e-12);
        // Prediction is native time; process and calibration time remain separate.
        assert!((model.predict(0, 0).expect("fixed native cost") - 0.01).abs() < 1e-12);
    }

    #[test]
    fn invalid_slopes_intercepts_noise_and_missing_byte_evidence_are_rejected() {
        assert!(fit(&observation(2, 200, 0.02), &observation(8, 800, 0.01)).is_none());
        assert!(fit(&observation(2, 200, 0.01), &observation(8, 800, 0.10)).is_none());
        assert!(fit(&observation(2, 200, 0.01), &observation(8, 800, 0.0105)).is_none());
        assert!(fit(&observation(2, 200, 0.01), &observation(8, 0, 0.02)).is_none());
        assert!(fit(&observation(0, 200, 0.01), &observation(8, 800, 0.02)).is_none());
        let missing_bytes = serde_json::to_vec(&json!({"type": "summary", "data": {
            "elapsed_total": {"secs": 0, "nanos": 12_000_000}, "stats": {"searches": 4}
        }}))
        .expect("missing byte metadata fixture");
        assert!(parse_summary(&missing_bytes, 0.04).is_none());
    }

    #[test]
    fn slightly_negative_free_intercept_uses_low_residual_nnls_boundary() {
        let small = observation(3, 300, 0.003);
        let large = observation(12, 1200, 0.0126);
        let fitted = fit_candidate(&small, &large).expect("valid constrained fit");
        assert_eq!(fitted.fixed_seconds, 0.0);
        assert_eq!(fitted.active_constraint, "fixed_zero");
        let expected = (3.0 * 0.003 + 12.0 * 0.0126) / (3.0 * 3.0 + 12.0 * 12.0);
        assert!((fitted.file_seconds - expected).abs() < 1e-12);
        assert!(fitted.normalized_l2_residual > 0.0 && fitted.normalized_l2_residual < 0.15);
        assert!(fit(&small, &large).is_some());
        let nonlinear = fit_candidate(&observation(2, 200, 0.01), &observation(8, 800, 0.10))
            .expect("boundary candidate still reports its residual");
        assert!(nonlinear.normalized_l2_residual > 0.15);
    }

    #[test]
    fn larger_small_file_batches_remain_within_the_same_logical_byte_budget() {
        let large_files = MAX_FILES as u64;
        let small_files = large_files / 4;
        let file_bytes = 256;
        assert!((large_files + small_files) * file_bytes <= MAX_LOGICAL_BYTES);
        let fitted = fit_candidate(
            &observation(
                small_files,
                small_files * file_bytes,
                0.001 + small_files as f64 * 0.0001,
            ),
            &observation(
                large_files,
                large_files * file_bytes,
                0.001 + large_files as f64 * 0.0001,
            ),
        )
        .expect("stronger separated batch evidence");
        assert!((fitted.fixed_seconds - 0.001).abs() < 1e-12);
        assert!((fitted.file_seconds - 0.0001).abs() < 1e-12);
    }

    #[test]
    fn unsupported_query_stops_before_candidate_metadata_or_process_work() {
        let result = measure(
            Path::new("not-launched.exe"),
            Path::new("."),
            &["--quiet".into(), "needle".into(), ".".into()],
            &scope(1, 1),
            Instant::now() + BUDGET,
        );
        assert!(result.model.is_none());
        assert_eq!(result.diagnostic["stage"], "argv");
        assert_eq!(result.diagnostic["selected_count"], 0);
        assert!(result.diagnostic["small"].is_null());
    }

    #[test]
    fn direct_directory_calibration_only_predicts_the_identical_measured_scope() {
        let observed = observation(10, 1000, 0.02);
        let mut report = Value::Null;
        let model = single_model(
            &observed,
            Instant::now(),
            Some((10, 1000)),
            &scope(10, 1000),
            "direct_same_scope_full_read",
            &mut report,
        )
        .expect("direct scope model");
        assert_eq!(model.predict(10, 1000), Some(0.02));
        assert_eq!(model.predict(11, 1000), None);
        assert_eq!(model.predict(10, 1001), None);
        assert_eq!(model.diagnostic["full_scope_was_read"], true);
    }

    #[test]
    fn representative_groups_include_file_count_and_mean_size_extremes() {
        let compact = Group {
            path: "many-small".into(),
            files: 100,
            bytes: 4000,
        };
        let large = Group {
            path: "large-complete".into(),
            files: 1,
            bytes: MAX_LOGICAL_BYTES,
        };
        let ordinary = Group {
            path: "ordinary".into(),
            files: 10,
            bytes: 1000,
        };
        let (files, mean) = representative(&[&compact, &large, &ordinary]);
        assert_eq!(files.path, compact.path);
        assert_eq!(mean.path, large.path);
        let observed = observation(1, MAX_LOGICAL_BYTES, 0.1);
        let mut report = Value::Null;
        let model = single_model(
            &observed,
            Instant::now(),
            None,
            &scope(2, MAX_LOGICAL_BYTES * 2),
            "complete_directory_single_point",
            &mut report,
        )
        .expect("single complete group");
        assert_eq!(model.predict(2, MAX_LOGICAL_BYTES * 2), Some(0.2));
        assert_eq!(model.diagnostic["full_scope_was_read"], false);
    }
}
