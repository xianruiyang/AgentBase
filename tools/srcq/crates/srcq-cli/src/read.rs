use std::ffi::OsString;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadCommand {
    pub path: PathBuf,
    pub start: usize,
    pub end: usize,
    pub number: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlobReadCommand {
    pub directory: PathBuf,
    pub glob: OsString,
    pub start: usize,
    pub end: usize,
    pub number: bool,
}

pub fn execute_glob(command: &GlobReadCommand) -> i32 {
    if let Err((code, message)) = validate_range(command.start, command.end) {
        eprintln!("srcq read: {message}");
        return code;
    }
    let path = match crate::query_gateway::select_unique_rg_file(&command.directory, &command.glob)
    {
        Ok(path) => path,
        Err(code) => return code,
    };
    execute(&ReadCommand {
        path,
        start: command.start,
        end: command.end,
        number: command.number,
    })
}

pub fn execute(command: &ReadCommand) -> i32 {
    match read_range(command) {
        Ok(text) => match write_selection(command, &text, io::stdout().lock()) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("srcq read: cannot write output: {error}");
                126
            }
        },
        Err((code, message)) => {
            eprintln!("srcq read: {message}");
            code
        }
    }
}

fn validate_range(start: usize, end: usize) -> Result<(), (i32, String)> {
    if start == 0 || end < start {
        return Err((
            125,
            "expected 1 <= start <= end (inclusive line numbers)".into(),
        ));
    }
    Ok(())
}

fn read_range(command: &ReadCommand) -> Result<String, (i32, String)> {
    validate_range(command.start, command.end)?;
    let path = &command.path;
    let io_error = |error| (126, format!("cannot read {}: {error}", path.display()));
    if command.start == 1 && command.end == usize::MAX {
        let bytes = std::fs::read(path).map_err(io_error)?;
        return crate::source_text::decode(path, bytes).map_err(|message| (125, message));
    }
    let file = std::fs::File::open(path).map_err(io_error)?;
    crate::source_text::decode_lines(file, command.start, command.end)
        .map_err(io_error)?
        .ok_or_else(|| {
            (
                125,
                format!(
                    "source is not valid UTF-8, BOM-marked UTF-16, or Windows GBK text: {}",
                    path.display()
                ),
            )
        })
}

fn write_selection(command: &ReadCommand, text: &str, out: impl Write) -> io::Result<()> {
    let text = if command.start == 1 {
        text.strip_prefix('\u{feff}').unwrap_or(text)
    } else {
        text
    };
    let mut out = BufWriter::with_capacity(64 * 1024, out);
    if command.number {
        for (index, line) in text.split_inclusive('\n').enumerate() {
            write!(out, "{}:{line}", command.start + index)?;
        }
    } else {
        out.write_all(text.as_bytes())?;
    }
    out.flush()
}
