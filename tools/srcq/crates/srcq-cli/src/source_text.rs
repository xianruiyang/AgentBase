use std::io::{self, BufRead, BufReader, Read, Seek};
use std::path::Path;

use encoding_rs::{DecoderResult, Encoding, GBK, UTF_16BE, UTF_16LE, UTF_8};

const BLOCK: usize = 64 * 1024;

/// A range still needs whole-file validation: a late byte may change the
/// encoding or invalidate the file. Retain only the requested lines until EOF.
pub(crate) fn decode_lines(
    file: impl Read + Seek,
    start: usize,
    end: usize,
) -> io::Result<Option<String>> {
    let mut input = BufReader::with_capacity(BLOCK, file);
    let encoding = match input.fill_buf()? {
        [0xff, 0xfe, ..] => UTF_16LE,
        [0xfe, 0xff, ..] => UTF_16BE,
        _ => UTF_8,
    };
    if encoding != UTF_8 {
        input.consume(2);
        return select_lines(&mut input, encoding, start, end);
    }
    if let Some(text) = select_lines(&mut input, UTF_8, start, end)? {
        return Ok(Some(text));
    }
    // Never mix a UTF-8 prefix with a GBK suffix.
    input.rewind()?;
    select_lines(&mut input, GBK, start, end)
}

fn select_lines(
    input: &mut impl BufRead,
    encoding: &'static Encoding,
    start: usize,
    end: usize,
) -> io::Result<Option<String>> {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut block = String::with_capacity(BLOCK);
    let mut selected = String::new();
    let mut line = 1;
    loop {
        let bytes = input.fill_buf()?;
        let eof = bytes.is_empty();
        block.clear();
        let (status, consumed) =
            decoder.decode_to_string_without_replacement(bytes, &mut block, eof);
        input.consume(consumed);
        if matches!(status, DecoderResult::Malformed(..))
            || ((encoding == UTF_8 || encoding == GBK) && block.as_bytes().contains(&0))
        {
            return Ok(None);
        }
        if line <= end {
            for fragment in block.split_inclusive('\n') {
                if line >= start {
                    selected.push_str(fragment);
                }
                if fragment.ends_with('\n') {
                    line += 1;
                    if line > end {
                        break;
                    }
                }
            }
        }
        if eof && status == DecoderResult::InputEmpty {
            return Ok(Some(selected));
        }
    }
}

/// Shared decoding contract for Windows source files. Keep UTF-8 BOM handling
/// with the consumer so existing symbol byte offsets are unchanged.
pub(crate) fn decode(file: &Path, source: Vec<u8>) -> Result<String, String> {
    let utf16 = source
        .strip_prefix(&[0xff, 0xfe])
        .map(|bytes| (bytes, true, "UTF-16LE"))
        .or_else(|| {
            source
                .strip_prefix(&[0xfe, 0xff])
                .map(|bytes| (bytes, false, "UTF-16BE"))
        });
    if let Some((bytes, little_endian, name)) = utf16 {
        if bytes.len() % 2 != 0 {
            return Err(format!(
                "{name} source has an incomplete code unit: {}",
                file.display()
            ));
        }
        let units: Vec<_> = bytes
            .chunks_exact(2)
            .map(|chunk| {
                if little_endian {
                    u16::from_le_bytes([chunk[0], chunk[1]])
                } else {
                    u16::from_be_bytes([chunk[0], chunk[1]])
                }
            })
            .collect();
        return String::from_utf16(&units)
            .map_err(|error| format!("cannot decode {name} source {}: {error}", file.display()));
    }
    if source.contains(&0) {
        return Err(format!(
            "source contains NUL bytes; UTF-16 text requires a BOM: {}",
            file.display()
        ));
    }
    match String::from_utf8(source) {
        Ok(text) => Ok(text),
        Err(error) => {
            let bytes = error.into_bytes();
            let (decoded, had_errors) = encoding_rs::GBK.decode_without_bom_handling(&bytes);
            if had_errors || decoded.contains('\0') {
                Err(format!(
                    "source is not valid UTF-8, BOM-marked UTF-16, or Windows GBK text: {}",
                    file.display()
                ))
            } else {
                Ok(decoded.into_owned())
            }
        }
    }
}
