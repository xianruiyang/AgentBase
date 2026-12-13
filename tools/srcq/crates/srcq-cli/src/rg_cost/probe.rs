//! Bounded metadata-only scope evidence. Native matching remains authoritative.
use ignore::{
    gitignore::{Gitignore, GitignoreBuilder},
    overrides::{Override, OverrideBuilder},
    types::{Types, TypesBuilder},
};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const TIME: Duration = Duration::from_millis(50);
const ENTRIES: u64 = 4096;
const DIRECTORIES: u64 = 64;
const EXTENDED_TIME: Duration = Duration::from_millis(350);
// Allow up to one filtered entry per candidate, still under the same
// single-thread time and directory ceilings. A file listing needs 59,751
// candidates to prove refusal, so a fixed 16K limit could never get there.
fn extended_entries(stop_at_files: u64) -> u64 {
    stop_at_files.saturating_mul(2).clamp(16_384, 120_000)
}
const EXTENDED_DIRECTORIES: u64 = 96;
const DEPTH: usize = 32;
const IGNORE_BYTES: u64 = 64 * 1024;
const TOTAL_IGNORE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Exact,
    LowerBound,
    Unknown,
}

pub(super) struct Probe {
    pub kind: Kind,
    pub files: u64,
    pub bytes: u64,
    pub entries: u64,
    pub directories: u64,
    pub elapsed: Duration,
    pub extended: bool,
}

struct Options {
    hidden: bool,
    no_ignore: bool,
    no_git: bool,
    no_parent: bool,
    no_global: bool,
    no_dot: bool,
    no_exclude: bool,
    depth: usize,
    max_size: u64,
    overrides: Override,
    types: Types,
}

#[derive(Default)]
struct Rules {
    rg: Vec<Gitignore>,
    dot: Vec<Gitignore>,
    git: Vec<Gitignore>,
    exclude: Vec<Gitignore>,
    repo: Option<PathBuf>,
}

#[derive(Clone, Copy)]
struct Limits {
    time: Duration,
    entries: u64,
    directories: u64,
}

struct State {
    started: Instant,
    limits: Limits,
    extension: Option<Limits>,
    result: Probe,
    stop_at_files: u64,
    ignore_files: u64,
    ignore_bytes: u64,
}
impl State {
    fn expired(&self) -> bool {
        self.started.elapsed() >= self.limits.time
    }
    fn extend(&mut self) -> bool {
        if self.result.directories == 0 {
            return false;
        }
        let Some(limits) = self.extension.take() else {
            return false;
        };
        if self.started.elapsed() >= limits.time {
            return false;
        }
        self.limits = limits;
        self.result.extended = true;
        true
    }
    fn check_time(&mut self) -> bool {
        if self.expired() && !self.extend() {
            self.lower();
            return false;
        }
        true
    }
    fn count_entry(&mut self) -> bool {
        if !self.check_time() {
            return false;
        }
        if self.result.entries >= self.limits.entries && !self.extend() {
            self.lower();
            return false;
        }
        self.result.entries += 1;
        true
    }
    fn unknown(&mut self) {
        self.result.kind = Kind::Unknown;
    }
    fn lower(&mut self) {
        if self.result.kind == Kind::Exact {
            self.result.kind = Kind::LowerBound;
        }
    }
    fn rule(&mut self, base: &Path, file: &Path) -> Result<Option<Gitignore>, ()> {
        if !self.check_time() {
            return Err(());
        }
        let metadata = match fs::symlink_metadata(file) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => {
                self.unknown();
                return Err(());
            }
        };
        if !metadata.is_file()
            || reparse(&metadata)
            || metadata.len() > IGNORE_BYTES
            || self.ignore_files >= 64
            || self.ignore_bytes + metadata.len() > TOTAL_IGNORE_BYTES
        {
            self.unknown();
            return Err(());
        }
        self.ignore_files += 1;
        let mut bytes = Vec::new();
        if fs::File::open(file)
            .and_then(|f| f.take(IGNORE_BYTES + 1).read_to_end(&mut bytes))
            .is_err()
            || bytes.len() as u64 > IGNORE_BYTES
        {
            self.unknown();
            return Err(());
        }
        self.ignore_bytes += bytes.len() as u64;
        if self.ignore_bytes > TOTAL_IGNORE_BYTES {
            self.unknown();
            return Err(());
        }
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(_) => {
                self.unknown();
                return Err(());
            }
        };
        let mut builder = GitignoreBuilder::new(base);
        for line in text.trim_start_matches('\u{feff}').lines() {
            if !self.check_time() {
                return Err(());
            }
            if builder.add_line(Some(file.to_path_buf()), line).is_err() {
                self.unknown();
                return Err(());
            }
        }
        builder.build().map(Some).map_err(|_| {
            self.unknown();
        })
    }
}

/// `effective` must include the already-expanded native configuration arguments.
/// `roots` are native positional paths after removing the pattern; an empty list
/// means cwd. Unsupported filtering returns Unknown rather than an overcount.
pub(super) fn probe(
    cwd: &Path,
    effective: &[OsString],
    roots: &[OsString],
    remaining: Duration,
    stop_at_files: u64,
) -> Probe {
    let started = Instant::now();
    let mut state = State {
        started,
        limits: Limits {
            time: TIME.min(remaining),
            entries: ENTRIES,
            directories: DIRECTORIES,
        },
        extension: Some(Limits {
            time: EXTENDED_TIME.min(remaining),
            entries: extended_entries(stop_at_files),
            directories: EXTENDED_DIRECTORIES,
        }),
        result: Probe {
            kind: Kind::Exact,
            files: 0,
            bytes: 0,
            entries: 0,
            directories: 0,
            elapsed: Duration::ZERO,
            extended: false,
        },
        stop_at_files,
        ignore_files: 0,
        ignore_bytes: 0,
    };
    let remote = |path: &Path| {
        matches!(path.components().next(),
        Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(),
            std::path::Prefix::UNC(_, _) | std::path::Prefix::VerbatimUNC(_, _)))
    };
    if remote(cwd) || roots.iter().any(|root| remote(Path::new(root))) {
        state.unknown();
    } else if let Some(options) = options(cwd, effective) {
        let roots: Vec<PathBuf> = if roots.is_empty() {
            vec![cwd.to_path_buf()]
        } else {
            roots.iter().map(|p| cwd.join(p)).collect()
        };
        // Overlapping roots and duplicate native arguments do not establish an
        // additive selected-file lower bound. Do not silently double count.
        let mut keys = std::collections::BTreeSet::new();
        let mut overlap = false;
        for root in &roots {
            if !state.check_time() {
                break;
            }
            // Terminate each key at a component boundary so a parent and its
            // first descendant sort together, even with a sibling like "a-b".
            let key = root
                .components()
                .collect::<PathBuf>()
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_lowercase()
                + "\\";
            if root
                .components()
                .any(|c| c == std::path::Component::ParentDir)
                || !keys.insert(key)
            {
                overlap = true;
                break;
            }
        }
        overlap |= keys
            .iter()
            .zip(keys.iter().skip(1))
            .any(|(a, b)| b.starts_with(a));
        if overlap {
            state.unknown();
        } else {
            for root in roots {
                if !state.check_time() {
                    break;
                }
                let Ok(metadata) = fs::symlink_metadata(&root) else {
                    state.unknown();
                    break;
                };
                // Explicit files bypass ignore rules in rg. Avoid walking
                // ancestors (including worktree .git indirection) for them.
                let mut rules = if metadata.is_dir() && !reparse(&metadata) {
                    let Ok(rules) = ancestors(&mut state, &root, &options) else {
                        break;
                    };
                    rules
                } else {
                    Rules::default()
                };
                visit(&mut state, &root, 0, true, &mut rules, &options, metadata);
                if state.result.kind != Kind::Exact {
                    break;
                }
            }
        }
    } else {
        state.unknown();
    }
    state.result.elapsed = started.elapsed();
    state.result
}

fn reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Reparse/offline/recall entries are never followed or sampled. Individual
    // metadata OS calls still have soft, rather than preemptive, time limits.
    metadata.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
}

fn hidden(path: &Path, metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x2 != 0
        || path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

fn ignored(rules: &Rules, path: &Path, directory: bool) -> Option<bool> {
    // ripgrep registers .rgignore as a custom matcher. Custom ignore matches
    // outrank every .ignore match, even when .ignore is deeper in the tree.
    for group in [&rules.rg, &rules.dot, &rules.git, &rules.exclude] {
        for rule in group.iter().rev() {
            let matched = rule.matched(path, directory);
            if matched.is_ignore() {
                return Some(true);
            }
            if matched.is_whitelist() {
                return Some(false);
            }
        }
    }
    None
}

fn selected(path: &Path, metadata: &fs::Metadata, rules: &Rules, options: &Options) -> bool {
    let directory = metadata.is_dir();
    let matched = options.overrides.matched(path, directory);
    if matched.is_ignore() {
        return false;
    }
    if matched.is_whitelist() {
        return true;
    }
    let ignored = if options.no_ignore {
        None
    } else {
        ignored(rules, path, directory)
    };
    if ignored == Some(true) {
        return false;
    }
    let typed = options.types.matched(path, directory);
    if typed.is_ignore() {
        return false;
    }
    options.hidden || !hidden(path, metadata) || ignored == Some(false) || typed.is_whitelist()
}

fn ancestors(state: &mut State, root: &Path, options: &Options) -> Result<Rules, ()> {
    let mut rules = Rules::default();
    if options.no_ignore {
        return Ok(rules);
    }
    let parent = root.parent().unwrap_or(root);
    let chain: Vec<_> = parent.ancestors().take(DEPTH + 2).collect();
    if chain.len() > DEPTH + 1 {
        state.unknown();
        return Err(());
    }
    // Gitignore applicability depends on a real repository. Git worktree .git
    // indirection requires another owner to resolve and is explicitly unknown.
    for ancestor in std::iter::once(&root).chain(chain.iter()) {
        if let Ok(metadata) = fs::symlink_metadata(ancestor.join(".git")) {
            if !metadata.is_dir() || reparse(&metadata) {
                state.unknown();
                return Err(());
            }
            rules.repo = Some(ancestor.to_path_buf());
            break;
        }
    }
    if !options.no_global && !options.no_git && rules.repo.is_some() {
        add_global(state, &mut rules)?;
    }
    if let Some(repo) = rules.repo.clone() {
        if !options.no_exclude && !options.no_git {
            if let Some(rule) = state.rule(&repo, &repo.join(".git/info/exclude"))? {
                rules.exclude.push(rule);
            }
        }
    }
    if !options.no_parent {
        for ancestor in chain.into_iter().rev() {
            if !options.no_dot {
                if let Some(rule) = state.rule(ancestor, &ancestor.join(".rgignore"))? {
                    rules.rg.push(rule);
                }
                if let Some(rule) = state.rule(ancestor, &ancestor.join(".ignore"))? {
                    rules.dot.push(rule);
                }
            }
            if !options.no_git
                && rules
                    .repo
                    .as_ref()
                    .is_some_and(|repo| ancestor.starts_with(repo))
            {
                if let Some(rule) = state.rule(ancestor, &ancestor.join(".gitignore"))? {
                    rules.git.push(rule);
                }
            }
        }
    }
    Ok(rules)
}

fn add_global(state: &mut State, rules: &mut Rules) -> Result<(), ()> {
    // Match ignore's documented home/XDG defaults. Custom excludesFile config
    // is not reinterpreted here; its semantics are returned to the native owner.
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".config")));
    for config in [
        home.as_ref().map(|p| p.join(".gitconfig")),
        xdg.as_ref().map(|p| p.join("git/config")),
    ]
    .into_iter()
    .flatten()
    {
        if state.expired() {
            state.lower();
            return Err(());
        }
        if let Ok(metadata) = fs::symlink_metadata(&config) {
            if reparse(&metadata) || metadata.len() > IGNORE_BYTES || state.ignore_files >= 64 {
                state.unknown();
                return Err(());
            }
            state.ignore_files += 1;
            let mut bytes = Vec::new();
            if fs::File::open(config)
                .and_then(|f| f.take(IGNORE_BYTES + 1).read_to_end(&mut bytes))
                .is_err()
                || bytes.len() as u64 > IGNORE_BYTES
            {
                state.unknown();
                return Err(());
            }
            state.ignore_bytes += bytes.len() as u64;
            if state.ignore_bytes > TOTAL_IGNORE_BYTES
                || String::from_utf8_lossy(&bytes)
                    .to_ascii_lowercase()
                    .contains("excludesfile")
            {
                state.unknown();
                return Err(());
            }
        }
    }
    if let Some(xdg) = xdg {
        if let Some(rule) = state.rule(Path::new(""), &xdg.join("git/ignore"))? {
            rules.exclude.insert(0, rule);
        }
    }
    Ok(())
}

fn visit(
    state: &mut State,
    path: &Path,
    depth: usize,
    explicit: bool,
    rules: &mut Rules,
    options: &Options,
    metadata: fs::Metadata,
) {
    if !state.check_time() {
        return;
    }
    if depth > options.depth {
        return;
    }
    if depth > DEPTH {
        state.lower();
        return;
    }
    let directory = metadata.is_dir();
    if !explicit && !selected(path, &metadata, rules, options) {
        return;
    }
    if reparse(&metadata) {
        state.unknown();
        return;
    }
    if metadata.is_file() {
        if metadata.len() > options.max_size {
            return;
        }
        state.result.files = state.result.files.saturating_add(1);
        state.result.bytes = state.result.bytes.saturating_add(metadata.len());
        if state.result.files >= state.stop_at_files {
            state.lower();
        }
        return;
    }
    if !directory {
        state.unknown();
        return;
    }
    if state.result.directories >= state.limits.directories && !state.extend() {
        state.lower();
        return;
    }
    state.result.directories += 1;
    if depth >= options.depth {
        return;
    }
    let lengths = (rules.rg.len(), rules.dot.len(), rules.git.len());
    visit_directory(state, path, depth, rules, options);
    rules.rg.truncate(lengths.0);
    rules.dot.truncate(lengths.1);
    rules.git.truncate(lengths.2);
}

fn visit_directory(
    state: &mut State,
    path: &Path,
    depth: usize,
    rules: &mut Rules,
    options: &Options,
) {
    if !options.no_ignore {
        if path.join(".git").exists() {
            // A nested repository changes git parent precedence. Conservatively
            // decline instead of retaining the outer repository's ignore stack.
            if rules.repo.as_deref() != Some(path) {
                state.unknown();
                return;
            }
        }
        for (name, enabled, git) in [
            (".rgignore", !options.no_dot, false),
            (".ignore", !options.no_dot, false),
            (".gitignore", !options.no_git && rules.repo.is_some(), true),
        ] {
            if enabled {
                match state.rule(path, &path.join(name)) {
                    Ok(Some(rule)) => {
                        if name == ".rgignore" {
                            rules.rg.push(rule);
                        } else if git {
                            rules.git.push(rule);
                        } else {
                            rules.dot.push(rule);
                        }
                    }
                    Ok(None) => (),
                    Err(()) => return,
                }
            }
        }
    }
    let directory = match fs::read_dir(path) {
        Ok(directory) => directory,
        Err(_) => {
            state.unknown();
            return;
        }
    };
    // Count before any filter or recursion. No ignore walker can consume an
    // unbounded number of excluded entries inside a single next() call.
    for entry in directory {
        if !state.count_entry() {
            return;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                state.unknown();
                return;
            }
        };
        // On Windows DirEntry metadata is supplied by enumeration, including
        // reparse attributes; reuse it throughout filtering and recursion.
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => {
                state.unknown();
                return;
            }
        };
        visit(
            state,
            &entry.path(),
            depth + 1,
            false,
            rules,
            options,
            metadata,
        );
        if state.result.kind != Kind::Exact {
            return;
        }
    }
}

fn options(cwd: &Path, args: &[OsString]) -> Option<Options> {
    let mut overrides = OverrideBuilder::new(cwd);
    let mut types = None;
    let types_builder = || {
        let mut builder = TypesBuilder::new();
        builder.add_defaults();
        builder
    };
    let mut result = Options {
        hidden: false,
        no_ignore: false,
        no_git: false,
        no_parent: false,
        no_global: false,
        no_dot: false,
        no_exclude: false,
        depth: usize::MAX,
        max_size: u64::MAX,
        overrides: OverrideBuilder::new(cwd).build().ok()?,
        types: TypesBuilder::new().build().ok()?,
    };
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].to_str()?;
        if argument == "--" {
            break;
        }
        if argument.starts_with("--") {
            let (flag, attached) = argument
                .split_once('=')
                .map_or((argument, None), |(a, b)| (a, Some(b)));
            let takes_value = matches!(
                flag,
                "--glob"
                    | "--iglob"
                    | "--type"
                    | "--type-not"
                    | "--max-depth"
                    | "--max-filesize"
                    | "--regexp"
                    | "--threads"
                    | "--color"
                    | "--encoding"
                    | "--max-count"
                    | "--max-columns"
                    | "--before-context"
                    | "--after-context"
                    | "--context"
                    | "--type-add"
                    | "--type-clear"
            );
            let value = if takes_value {
                if let Some(value) = attached {
                    Some(value)
                } else {
                    index += 1;
                    Some(args.get(index)?.to_str()?)
                }
            } else {
                if attached.is_some() {
                    return None;
                }
                None
            };
            match flag {
                "--glob" => {
                    overrides.case_insensitive(false).ok()?;
                    overrides.add(value?).ok()?;
                }
                "--iglob" => {
                    overrides.case_insensitive(true).ok()?;
                    overrides.add(value?).ok()?;
                }
                "--type" => {
                    types.get_or_insert_with(types_builder).select(value?);
                }
                "--type-not" => {
                    types.get_or_insert_with(types_builder).negate(value?);
                }
                "--type-add" => {
                    types
                        .get_or_insert_with(types_builder)
                        .add_def(value?)
                        .ok()?;
                }
                "--type-clear" => {
                    types.get_or_insert_with(types_builder).clear(value?);
                }
                "--max-depth" => result.depth = value?.parse().ok()?,
                "--max-filesize" => result.max_size = size(value?)?,
                "--hidden" => result.hidden = true,
                "--no-hidden" => result.hidden = false,
                "--no-ignore" => result.no_ignore = true,
                "--ignore" => result.no_ignore = false,
                "--no-ignore-vcs" => result.no_git = true,
                "--no-ignore-parent" => result.no_parent = true,
                "--no-ignore-global" => result.no_global = true,
                "--no-ignore-dot" => result.no_dot = true,
                "--no-ignore-exclude" => result.no_exclude = true,
                "--files"
                | "--no-config"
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
                | "--multiline"
                | "--multiline-dotall"
                | "--crlf"
                | "--pcre2"
                | "--only-matching"
                | "--trim"
                | "--stats"
                | "--quiet" => (),
                _ if takes_value => (),
                _ => return None,
            }
        } else if argument.starts_with('-') && argument != "-" {
            for (offset, flag) in argument[1..].char_indices() {
                if "egtTjABCmME".contains(flag) {
                    let tail = &argument[1 + offset + flag.len_utf8()..];
                    let value = if tail.is_empty() {
                        index += 1;
                        args.get(index)?.to_str()?
                    } else {
                        tail
                    };
                    match flag {
                        'g' => {
                            overrides.case_insensitive(false).ok()?;
                            overrides.add(value).ok()?;
                        }
                        't' => {
                            types.get_or_insert_with(types_builder).select(value);
                        }
                        'T' => {
                            types.get_or_insert_with(types_builder).negate(value);
                        }
                        _ => (),
                    }
                    break;
                }
                match flag {
                    'u' => {
                        if result.no_ignore {
                            if result.hidden {
                                return None;
                            }
                            result.hidden = true;
                        } else {
                            result.no_ignore = true;
                        }
                    }
                    'a' | 'F' | 'i' | 'n' | 's' | 'S' | 'w' | 'x' | 'N' | 'H' | '0' | 'c' | 'l'
                    | 'v' | 'I' | 'U' | 'o' | 'P' | 'q' => (),
                    _ => return None,
                }
            }
        }
        index += 1;
    }
    result.overrides = overrides.build().ok()?;
    if let Some(types) = types {
        result.types = types.build().ok()?;
    }
    Some(result)
}

fn size(value: &str) -> Option<u64> {
    let (digits, multiplier) = match value.as_bytes().last().copied()? {
        b'K' | b'k' => (&value[..value.len() - 1], 1024u64),
        b'M' | b'm' => (&value[..value.len() - 1], 1024u64.pow(2)),
        b'G' | b'g' => (&value[..value.len() - 1], 1024u64.pow(3)),
        _ => (value, 1),
    };
    digits.parse::<u64>().ok()?.checked_mul(multiplier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, bytes: usize) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("fixture directory");
        fs::write(path, vec![b'x'; bytes]).expect("fixture file");
    }

    // Exercise the real traversal with isolated rule ancestry and generous time;
    // deterministic entry limits test boundedness without wall-clock assertions.
    fn run(root: &Path, args: &[&str], entry_limit: u64) -> Probe {
        run_with_extension(root, args, entry_limit, None)
    }

    fn run_with_extension(
        root: &Path,
        args: &[&str],
        entry_limit: u64,
        extension: Option<Limits>,
    ) -> Probe {
        let options = options(
            root,
            &args
                .iter()
                .map(|arg| OsString::from(*arg))
                .collect::<Vec<_>>(),
        )
        .expect("supported fixture options");
        let mut state = State {
            started: Instant::now(),
            limits: Limits {
                time: Duration::from_secs(60),
                entries: entry_limit,
                directories: DIRECTORIES,
            },
            extension,
            result: Probe {
                kind: Kind::Exact,
                files: 0,
                bytes: 0,
                entries: 0,
                directories: 0,
                elapsed: Duration::ZERO,
                extended: false,
            },
            stop_at_files: u64::MAX,
            ignore_files: 0,
            ignore_bytes: 0,
        };
        let mut rules = Rules::default();
        if root.join(".git").is_dir() {
            rules.repo = Some(root.to_path_buf());
        }
        visit(
            &mut state,
            root,
            0,
            true,
            &mut rules,
            &options,
            fs::symlink_metadata(root).expect("root metadata"),
        );
        state.result
    }

    #[test]
    fn supported_options_and_explicit_files_use_the_same_bounded_probe() {
        use srcq_core::process::RgResources;
        let fixture = tempfile::tempdir().expect("isolated root");
        let root = fixture.path();
        // Worktree indirection is intentionally unknown for directories, but
        // is irrelevant for an explicit input file.
        fs::write(root.join(".git"), "gitdir: elsewhere").expect("worktree");
        write(root, "file.txt", 10);
        for option in ["-nS", "--smart-case", "--vimgrep", "--column"] {
            let args = ["--no-config", option, "pattern", "file.txt"].map(OsString::from);
            let (false, effective, roots, false) = RgResources::cost_input(&args).expect("args")
            else {
                panic!("expected filesystem search")
            };
            let result = probe(root, &effective, &roots, Duration::from_secs(1), 100);
            assert_eq!(result.kind, Kind::Exact, "{option}");
            assert_eq!((result.files, result.bytes, result.directories), (1, 10, 0));
        }
        for listing in [false, true] {
            let threshold = super::super::first_over_limit(listing);
            assert!(extended_entries(threshold) >= threshold * 2);
        }
    }

    #[test]
    fn nested_ignore_rules_do_not_escape_to_siblings() {
        let fixture = tempfile::tempdir().expect("root");
        for name in ["a", "b"] {
            write(fixture.path(), &format!("{name}/a.txt"), 1);
            write(fixture.path(), &format!("{name}/b.txt"), 1);
            fs::write(
                fixture.path().join(name).join(".ignore"),
                format!("{name}.txt\n"),
            )
            .expect("ignore");
        }
        let result = run(fixture.path(), &[], ENTRIES);
        assert_eq!((result.kind, result.files), (Kind::Exact, 2));
    }

    #[test]
    fn explicit_root_counts_selected_logical_bytes() {
        let fixture = tempfile::tempdir().expect("isolated root");
        write(fixture.path(), "one.txt", 3);
        write(fixture.path(), "sub/two.txt", 7);
        let result = run(fixture.path(), &["--no-ignore", "--hidden"], ENTRIES);
        assert_eq!(result.kind, Kind::Exact);
        assert_eq!((result.files, result.bytes, result.entries), (2, 10, 3));
        assert_eq!(result.directories, 2);
    }

    #[test]
    fn sufficient_actual_count_stops_before_enumerating_remaining_files() {
        let fixture = tempfile::tempdir().expect("isolated root");
        for index in 0..12 {
            write(fixture.path(), &format!("candidate-{index}.txt"), 3);
        }
        let args = ["--no-ignore", "--hidden"].map(OsString::from);
        let result = probe(fixture.path(), &args, &[], Duration::from_secs(1), 8);
        assert_eq!(result.kind, Kind::LowerBound);
        assert_eq!((result.files, result.bytes, result.entries), (8, 24, 8));
    }

    #[test]
    fn ignored_items_still_exhaust_the_entry_limit() {
        let fixture = tempfile::tempdir().expect("isolated root");
        fs::write(fixture.path().join(".ignore"), b"*.tmp\n").expect("ignore fixture");
        for index in 0..12 {
            write(fixture.path(), &format!("excluded-{index}.tmp"), 1);
        }
        let result = run(
            fixture.path(),
            &["--no-ignore-global", "--no-ignore-parent"],
            8,
        );
        assert_eq!(result.kind, Kind::LowerBound);
        assert_eq!(result.entries, 8);
        assert_eq!((result.files, result.bytes), (0, 0));
    }

    #[test]
    fn extended_listing_can_prove_a_filtered_root_is_small() {
        let fixture = tempfile::tempdir().expect("isolated root");
        for index in 0..12 {
            write(fixture.path(), &format!("excluded-{index}.tmp"), 1);
        }
        write(fixture.path(), "selected/a.txt", 7);
        let result = run_with_extension(
            fixture.path(),
            &["--no-ignore", "--glob", "*.txt"],
            8,
            Some(Limits {
                time: Duration::from_secs(60),
                entries: 16,
                directories: DIRECTORIES,
            }),
        );
        assert!(result.extended);
        assert_eq!(result.kind, Kind::Exact);
        assert_eq!((result.files, result.bytes, result.entries), (1, 7, 14));
    }

    #[test]
    fn unfinished_expanded_root_reports_only_visited_files() {
        let fixture = tempfile::tempdir().expect("isolated root");
        for index in 0..24 {
            write(fixture.path(), &format!("branch-{index}/a.txt"), 3);
            write(fixture.path(), &format!("branch-{index}/b.txt"), 4);
        }
        let result = run_with_extension(
            fixture.path(),
            &["--no-ignore"],
            8,
            Some(Limits {
                time: Duration::from_secs(60),
                entries: 20,
                directories: DIRECTORIES,
            }),
        );
        assert!(result.extended);
        assert_eq!(result.kind, Kind::LowerBound);
        assert_eq!(result.directories, 8);
        assert_eq!((result.files, result.entries), (13, 20));
    }

    #[test]
    fn native_style_filters_select_the_expected_fixture_paths() {
        let fixture = tempfile::tempdir().expect("isolated root");
        let root = fixture.path();
        fs::create_dir(root.join(".git")).expect("repository marker");
        fs::write(root.join(".gitignore"), b"git.txt\n").expect("git ignore");
        fs::write(root.join(".ignore"), b"dot.txt\n").expect("dot ignore");
        for (path, bytes) in [
            ("keep.rs", 3),
            ("keep.txt", 4),
            ("git.txt", 5),
            ("dot.txt", 6),
            (".hidden.rs", 7),
            (".hidden-dir/deep.rs", 11),
            (".git/objects/object", 9),
            ("big.rs", 20),
            ("sub/deep.rs", 9),
        ] {
            write(root, path, bytes);
        }
        let result = run(root, &["--no-ignore-global", "--no-ignore-parent"], ENTRIES);
        assert_eq!(result.kind, Kind::Exact);
        assert_eq!((result.files, result.bytes), (4, 36));
        let filtered = run(
            root,
            &[
                "--no-ignore-global",
                "--no-ignore-parent",
                "--hidden",
                "--glob",
                "*.rs",
                "--type",
                "rust",
                "--max-depth",
                "1",
                "--max-filesize",
                "10",
            ],
            ENTRIES,
        );
        assert_eq!(filtered.kind, Kind::Exact);
        assert_eq!((filtered.files, filtered.bytes), (2, 10));
        let hidden_root = [OsString::from(".hidden-dir")];
        let args = ["--no-ignore"].map(OsString::from);
        let explicit = probe(root, &args, &hidden_root, Duration::from_secs(1), u64::MAX);
        assert_eq!(explicit.kind, Kind::Exact);
        assert_eq!((explicit.files, explicit.bytes), (1, 11));
    }

    #[test]
    fn wide_root_counts_a_lower_bound_under_directory_budget() {
        let fixture = tempfile::tempdir().expect("isolated root");
        for branch in 0..80 {
            write(fixture.path(), &format!("branch-{branch:03}/item.txt"), 4);
        }
        let result = run(fixture.path(), &["--no-ignore"], ENTRIES);
        assert_eq!(result.kind, Kind::LowerBound);
        assert_eq!(result.directories, DIRECTORIES);
        assert_eq!(result.files, DIRECTORIES - 1);
    }

    #[test]
    fn rgignore_outranks_deeper_dot_ignore_and_respects_disable() {
        let fixture = tempfile::tempdir().expect("isolated root");
        let root = fixture.path();
        fs::write(root.join(".rgignore"), b"blocked.txt\nallowed.txt\n").expect("custom ignore");
        write(root, "nested/blocked.txt", 5);
        write(root, "nested/allowed.txt", 7);
        write(root, "nested/keep.txt", 3);
        fs::write(root.join("nested/.ignore"), b"!blocked.txt\n!allowed.txt\n")
            .expect("deeper dot ignore");
        fs::write(root.join("nested/.rgignore"), b"!allowed.txt\n").expect("deeper custom ignore");
        let result = run(root, &["--no-ignore-global", "--no-ignore-parent"], ENTRIES);
        assert_eq!(result.kind, Kind::Exact);
        assert_eq!((result.files, result.bytes), (2, 10));
        let disabled = run(
            root,
            &[
                "--no-ignore-global",
                "--no-ignore-parent",
                "--no-ignore-dot",
            ],
            ENTRIES,
        );
        assert_eq!(disabled.kind, Kind::Exact);
        assert_eq!((disabled.files, disabled.bytes), (3, 15));
    }

    #[test]
    fn canonical_local_verbatim_disk_is_not_unc() {
        let fixture = tempfile::tempdir().expect("isolated root");
        write(fixture.path(), "local.txt", 7);
        let local = fs::canonicalize(fixture.path()).expect("Windows verbatim local path");
        assert!(
            matches!(local.components().next(), Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_)))
        );
        let args: Vec<OsString> = ["--no-ignore", "--hidden"].map(OsString::from).to_vec();
        let result = probe(&local, &args, &[], Duration::from_secs(60), u64::MAX);
        assert_eq!(result.kind, Kind::Exact);
        assert_eq!((result.files, result.bytes), (1, 7));
        for unc in [r"\\server\share\scope", r"\\?\UNC\server\share\scope"] {
            let result = probe(
                Path::new(unc),
                &args,
                &[],
                Duration::from_secs(60),
                u64::MAX,
            );
            assert_eq!(result.kind, Kind::Unknown);
            assert_eq!(result.entries, 0);
        }
    }
}
