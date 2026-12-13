use std::{collections::BTreeMap, io::Write, path::Path};

use serde_json::{json, Map, Value};
use srcq_core::{
    cache::{CacheIndexRecord, VerifiedCache},
    codec::{write_compact_yaml_document, write_yaml_document},
    invocation::OutputFormat,
    processors::ProcessError,
};

use crate::ProcessInput;

use super::{open_cache, ProcessCommandError};

const CONTAINING_SCHEMA: &str = "sgy.process.containing/v1";
const GROUPED_LOCATIONS_SCHEMA: &str = "sgy.process.grouped-locations/v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Position {
    line: u64,
    column: u64,
}

impl Position {
    const fn new(line: u64, column: u64) -> Self {
        Self { line, column }
    }

    const fn before_or_equal(self, other: Self) -> bool {
        self.line < other.line || self.line == other.line && self.column <= other.column
    }

    const fn strictly_before(self, other: Self) -> bool {
        self.line < other.line || self.line == other.line && self.column < other.column
    }

    fn to_value(self) -> Value {
        json!({"line": self.line, "column": self.column})
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SourceRange {
    start: Position,
    end: Position,
}

impl SourceRange {
    fn parse(value: &Value) -> Option<Self> {
        let position = |value: &Value| {
            Some(Position::new(
                value.get("line")?.as_u64()?,
                value.get("column")?.as_u64()?,
            ))
        };
        let range = Self {
            start: position(value.get("start")?)?,
            end: position(value.get("end")?)?,
        };
        range.start.strictly_before(range.end).then_some(range)
    }

    const fn contains_position(self, position: Position) -> bool {
        self.start.before_or_equal(position) && position.strictly_before(self.end)
    }

    const fn strictly_contains(self, other: Self) -> bool {
        self.start.before_or_equal(other.start)
            && other.end.before_or_equal(self.end)
            && (self.start.line != other.start.line
                || self.start.column != other.start.column
                || self.end.line != other.end.line
                || self.end.column != other.end.column)
    }

    fn to_value(self) -> Value {
        json!({"start": self.start.to_value(), "end": self.end.to_value()})
    }

    fn compact(self) -> String {
        format!(
            "{}:{}-{}:{}",
            self.start.line, self.start.column, self.end.line, self.end.column
        )
    }
}

#[derive(Clone, Debug)]
struct CachedLocation {
    id: u64,
    file: String,
    range: SourceRange,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ContainingOptions {
    pub include_text: bool,
    pub output_format: OutputFormat,
}

pub(super) fn execute_containing(
    input: &ProcessInput,
    file: &str,
    line: u64,
    column: u64,
    options: ContainingOptions,
    launch_cwd: &Path,
    output: &mut impl Write,
) -> Result<(), ProcessCommandError> {
    let (cache_id, cache) = location_cache(input, launch_cwd)?;
    // Validate before selection, including an eventual empty result.
    let mut source = verified_source(&cache, file)?;
    let target = normalized_file(file);
    let position = Position::new(line, column);
    let mut candidates = Vec::new();
    for record in cache.iter_records()? {
        let record = record?;
        let record_file = record.file.as_deref().ok_or_else(|| {
            ProcessError::InvalidArgument(format!(
                "cache result {} has no source file; containing selection is incomplete",
                record.id
            ))
        })?;
        if normalized_file(record_file) != target {
            continue;
        }
        let range = indexed_range(&record)?;
        if range.contains_position(position) {
            candidates.push(CachedLocation {
                id: record.id,
                file: record_file.to_owned(),
                range,
            });
        }
    }
    let selected: Vec<CachedLocation> = candidates
        .iter()
        .filter(|candidate| {
            !candidates.iter().any(|other| {
                candidate.id != other.id && candidate.range.strictly_contains(other.range)
            })
        })
        .cloned()
        .collect();
    source.index_lines(selected.iter());
    let mut results = Vec::new();
    let mut model_lines = Vec::new();
    let mut read = cache.ordered_reader()?;
    for selected in &selected {
        let native = read(selected.id)?;
        let text = verify_cached_location(&source, selected, &native)?;
        if options.output_format == OutputFormat::Model {
            model_lines.push(format!(
                "{}:{}",
                selected.file.replace('\\', "/"),
                selected.range.compact()
            ));
            if options.include_text {
                model_lines.push(text.trim_end_matches(['\r', '\n']).to_owned());
            }
            continue;
        }
        let mut result = Map::new();
        result.insert("ordinal".to_owned(), Value::from(selected.id));
        result.insert("file".to_owned(), Value::String(selected.file.clone()));
        result.insert("range".to_owned(), selected.range.to_value());
        if options.include_text {
            result.insert("text".to_owned(), Value::String(text.to_owned()));
        }
        results.push(Value::Object(result));
    }
    if options.output_format == OutputFormat::Model {
        return write_model_lines(&model_lines, output);
    }
    let report = json!({
        "_sgy": {
            "schema": CONTAINING_SCHEMA,
            "cache": cache_id,
            "file": file.replace('\\', "/"),
            "position": position.to_value(),
            "candidates": candidates.len(),
            "selected": selected.len(),
            "selection_complete": true,
            "source_verified_records": selected.len(),
            "text_included": options.include_text,
        },
        "results": results,
    });
    write_yaml_document(&report, output, false).map_err(ProcessError::from)?;
    Ok(())
}

pub(super) fn execute_grouped_locations(
    input: &ProcessInput,
    file: Option<&str>,
    offset: usize,
    limit: usize,
    output_format: OutputFormat,
    launch_cwd: &Path,
    output: &mut impl Write,
) -> Result<(), ProcessCommandError> {
    let (cache_id, cache) = location_cache(input, launch_cwd)?;
    let target = file.map(normalized_file);
    let mut page = Vec::new();
    let mut total = 0;
    let mut unprojectable = 0_u64;
    for record in cache.iter_records()? {
        let record = record?;
        let Some(record_file) = record.file.as_deref() else {
            unprojectable = unprojectable.saturating_add(1);
            continue;
        };
        if target
            .as_ref()
            .is_some_and(|target| normalized_file(record_file) != *target)
        {
            continue;
        }
        let Some(range) = record.range.as_ref().and_then(SourceRange::parse) else {
            unprojectable = unprojectable.saturating_add(1);
            continue;
        };
        total += 1;
        if total <= offset || page.len() >= limit {
            continue;
        }
        page.push(CachedLocation {
            id: record.id,
            file: record_file.to_owned(),
            range,
        });
    }
    let mut groups: Vec<Vec<&CachedLocation>> = Vec::new();
    let mut group_index = BTreeMap::new();
    for location in &page {
        let index = group_index
            .entry(normalized_file(&location.file))
            .or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
        groups[*index].push(location);
    }
    let mut read = cache.page_reader(page.iter().map(|location| location.id))?;
    let mut grouped = Vec::with_capacity(groups.len());
    for group in groups {
        let file = &group[0].file;
        let mut source = verified_source(&cache, file)?;
        source.index_lines(group.iter().copied());
        let mut ranges = Vec::with_capacity(group.len());
        for location in group {
            verify_cached_location(&source, location, &read(location.id)?)?;
            ranges.push(location.range.compact());
        }
        grouped.push((file.clone(), ranges));
    }
    let shown = page.len();
    let has_more = offset.saturating_add(shown) < total;
    if output_format == OutputFormat::Model {
        let mut lines = Vec::new();
        for (path, ranges) in &grouped {
            lines.push(path.replace('\\', "/"));
            lines.extend(ranges.iter().map(|range| format!("  {range}")));
        }
        if has_more {
            lines.push(format!(
                "@more shown={shown} omitted={} cache={cache_id} after={}",
                total.saturating_sub(offset.saturating_add(shown)),
                offset.saturating_add(shown)
            ));
        }
        if unprojectable > 0 {
            lines.push(format!("@unprojectable {unprojectable}"));
        }
        return write_model_lines(&lines, output);
    }
    let results: Vec<Value> = grouped
        .into_iter()
        .map(|(file, ranges)| json!({"file": file, "ranges": ranges}))
        .collect();
    let mut metadata = Map::new();
    metadata.insert(
        "schema".to_owned(),
        Value::String(GROUPED_LOCATIONS_SCHEMA.to_owned()),
    );
    metadata.insert("cache".to_owned(), Value::String(cache_id));
    metadata.insert("total".to_owned(), Value::from(total));
    metadata.insert("shown".to_owned(), Value::from(shown));
    metadata.insert(
        "omitted".to_owned(),
        Value::from(total.saturating_sub(shown)),
    );
    metadata.insert("offset".to_owned(), Value::from(offset));
    metadata.insert(
        "complete".to_owned(),
        Value::Bool(offset == 0 && !has_more && unprojectable == 0),
    );
    metadata.insert("unprojectable".to_owned(), Value::from(unprojectable));
    metadata.insert("source_verified_records".to_owned(), Value::from(shown));
    if has_more {
        metadata.insert(
            "next_offset".to_owned(),
            Value::from(offset.saturating_add(shown)),
        );
    }
    let report = json!({"_sgy": metadata, "results": results});
    write_compact_yaml_document(&report, output).map_err(ProcessError::from)?;
    Ok(())
}

fn write_model_lines(lines: &[String], output: &mut impl Write) -> Result<(), ProcessCommandError> {
    if !lines.is_empty() {
        output
            .write_all(lines.join("\n").as_bytes())
            .and_then(|()| output.write_all(b"\n"))
            .map_err(ProcessCommandError::Output)?;
    }
    Ok(())
}

fn location_cache(
    input: &ProcessInput,
    launch_cwd: &Path,
) -> Result<(String, VerifiedCache), ProcessCommandError> {
    let ProcessInput::Cache(cache_id) = input else {
        return Err(ProcessError::InvalidArgument(
            "location projection requires --cache-id".to_owned(),
        )
        .into());
    };
    let cache = open_cache(cache_id, launch_cwd)?;
    if cache
        .metadata()
        .pointer("/source/format")
        .and_then(Value::as_str)
        == Some("sarif")
    {
        return Err(ProcessError::InvalidArgument(
            "location projection requires native ast-grep JSON ranges, not SARIF".to_owned(),
        )
        .into());
    }
    Ok((cache_id.clone(), cache))
}

fn indexed_range(record: &CacheIndexRecord) -> Result<SourceRange, ProcessCommandError> {
    record
        .range
        .as_ref()
        .and_then(SourceRange::parse)
        .ok_or_else(|| {
            ProcessError::InvalidArgument(format!(
                "cache result {} has no valid 0-based range",
                record.id
            ))
            .into()
        })
}

fn verify_cached_location<'a>(
    source: &VerifiedSource,
    location: &CachedLocation,
    native: &'a Value,
) -> Result<&'a str, ProcessCommandError> {
    let native_file = native.get("file").and_then(Value::as_str).ok_or_else(|| {
        ProcessError::InvalidArgument(format!("cache result {} has no source file", location.id))
    })?;
    let native_range = native
        .get("range")
        .and_then(SourceRange::parse)
        .ok_or_else(|| {
            ProcessError::InvalidArgument(format!(
                "cache result {} has no valid source range",
                location.id
            ))
        })?;
    let text = native.get("text").and_then(Value::as_str).ok_or_else(|| {
        ProcessError::InvalidArgument(format!(
            "cache result {} has no complete source text",
            location.id
        ))
    })?;
    if normalized_file(native_file) != normalized_file(&location.file)
        || native_range != location.range
    {
        return Err(ProcessError::InvalidArgument(format!(
            "cache result {} disagrees with its verified location index",
            location.id
        ))
        .into());
    }
    let current = source_slice(source, native_range).map_err(|_| {
        ProcessError::InvalidArgument(format!(
            "cached source for {native_file:?} changed; rerun ast-grep before reusing locations"
        ))
    })?;
    if current != text.as_bytes() {
        return Err(ProcessError::InvalidArgument(format!(
            "cached source for {native_file:?} changed; rerun ast-grep before reusing locations"
        ))
        .into());
    }
    Ok(text)
}

struct VerifiedSource {
    bytes: Vec<u8>,
    // Only the line boundaries referenced by this group, including EOF.
    lines: BTreeMap<u64, (usize, usize)>,
}

fn verified_source(
    cache: &VerifiedCache,
    file: &str,
) -> Result<VerifiedSource, ProcessCommandError> {
    let expected = cache.source_fingerprint(file).ok_or_else(|| {
        ProcessError::InvalidArgument(format!(
            "cache has no pre-execution fingerprint for {file:?}; rerun srcq exec with --cache on --fingerprint-file"
        ))
    })?;
    let cwd = cache
        .metadata()
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or_else(|| ProcessError::InvalidArgument("cache metadata cwd is missing".to_owned()))?;
    let (actual, bytes) =
        srcq_core::cache::SourceFingerprint::capture_with_bytes(Path::new(cwd), Path::new(file))?;
    if &actual != expected {
        return Err(ProcessError::InvalidArgument(format!(
            "cached source for {file:?} changed; rerun ast-grep before reusing locations"
        ))
        .into());
    }
    Ok(VerifiedSource {
        bytes,
        lines: BTreeMap::new(),
    })
}

impl VerifiedSource {
    fn index_lines<'a>(&mut self, locations: impl Iterator<Item = &'a CachedLocation>) {
        let mut wanted: Vec<u64> = locations
            .flat_map(|location| [location.range.start.line, location.range.end.line])
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        if wanted.is_empty() {
            return;
        }
        let bytes = &self.bytes;
        let mut start = 0;
        let mut wanted = wanted.into_iter().peekable();
        for (number, end) in bytes
            .iter()
            .enumerate()
            .filter_map(|(index, byte)| (*byte == b'\n').then_some(index + 1))
            .chain(std::iter::once(bytes.len()))
            .enumerate()
        {
            if wanted.peek().copied() == Some(number as u64) {
                self.lines.insert(number as u64, (start, end));
                wanted.next();
                if wanted.peek().is_none() {
                    break;
                }
            }
            start = end;
        }
    }
}

fn source_slice(source: &VerifiedSource, range: SourceRange) -> Result<&[u8], ProcessCommandError> {
    let offset = |position: Position| -> Result<usize, ProcessCommandError> {
        let column = usize::try_from(position.column).map_err(|_| {
            ProcessError::InvalidArgument("source position column is too large".to_owned())
        })?;
        let &(start, end) = source.lines.get(&position.line).ok_or_else(|| {
            ProcessError::InvalidArgument(
                "cached source line is outside the current file".to_owned(),
            )
        })?;
        let value = start
            .checked_add(column)
            .ok_or_else(|| ProcessError::InvalidArgument("source position overflow".to_owned()))?;
        if value > end {
            return Err(ProcessError::InvalidArgument(
                "cached source column is outside the current line".to_owned(),
            )
            .into());
        }
        Ok(value)
    };
    let start = offset(range.start)?;
    let end = offset(range.end)?;
    if start > end || end > source.bytes.len() {
        return Err(ProcessError::InvalidArgument(
            "cached source range is invalid for the current file".to_owned(),
        )
        .into());
    }
    Ok(&source.bytes[start..end])
}

fn normalized_file(value: &str) -> String {
    let normalized = value.replace('\\', "/");
    normalized
        .strip_prefix("./")
        .unwrap_or(&normalized)
        .to_ascii_lowercase()
}
