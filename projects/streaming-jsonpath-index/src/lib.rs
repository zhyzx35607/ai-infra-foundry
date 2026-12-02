mod path;
pub mod storage;

use path::{parse_paths, PathLimits};
use serde_json::Value;
use std::io::{self, BufRead};
use storage::{Posting, Scalar};

#[derive(Clone, Debug)]
pub struct IndexLimits {
    pub max_line_bytes: usize,
    pub max_token_bytes: usize,
    pub max_depth: usize,
    pub max_paths: usize,
    pub max_postings: usize,
}

impl Default for IndexLimits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1024 * 1024,
            max_token_bytes: 4096,
            max_depth: 128,
            max_paths: 256,
            max_postings: 10_000_000,
        }
    }
}

pub fn index_jsonl<R: BufRead>(
    mut reader: R,
    expressions: &[String],
    limits: &IndexLimits,
) -> Result<Vec<Posting>, Box<dyn std::error::Error>> {
    if expressions.is_empty() || expressions.len() > limits.max_paths {
        return Err(format!("path count must be between 1 and {}", limits.max_paths).into());
    }
    let path_limits = PathLimits {
        max_depth: limits.max_depth,
        max_token_bytes: limits.max_token_bytes,
        max_paths: limits.max_paths,
    };
    let paths = parse_paths(expressions.iter().map(String::as_str), path_limits)?;
    let mut postings = Vec::new();
    let mut line_number = 0u64;
    let mut byte_offset = 0u64;
    loop {
        let mut line = Vec::new();
        let mut terminated = false;
        while !terminated {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                break;
            }
            let length = available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(available.len(), |pos| pos + 1);
            if line.len().saturating_add(length) > limits.max_line_bytes {
                return Err(format!("JSONL line exceeds {} bytes", limits.max_line_bytes).into());
            }
            terminated = available.get(length - 1) == Some(&b'\n');
            line.extend_from_slice(&available[..length]);
            reader.consume(length);
        }
        if line.is_empty() {
            break;
        }
        line_number = line_number.checked_add(1).ok_or("line number overflow")?;
        let this_offset = byte_offset;
        byte_offset = byte_offset
            .checked_add(line.len() as u64)
            .ok_or("byte offset overflow")?;
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let document: Value = serde_json::from_slice(&line)?;
        validate_document(&document, limits.max_depth, limits.max_token_bytes)?;
        for path in &paths {
            for value in path.extract(&document) {
                if let Some(value) = Scalar::from_json(value) {
                    if postings.len() == limits.max_postings {
                        return Err(format!("posting count exceeds {}", limits.max_postings).into());
                    }
                    postings.push(Posting {
                        path: path.source.clone(),
                        value,
                        line: line_number,
                        byte_offset: this_offset,
                    });
                }
            }
        }
    }
    Ok(postings)
}

fn validate_document(
    document: &Value,
    max_depth: usize,
    max_token_bytes: usize,
) -> Result<(), &'static str> {
    let mut pending = vec![(document, 0usize)];
    while let Some((value, depth)) = pending.pop() {
        if depth > max_depth {
            return Err("JSON document depth exceeds configured limit");
        }
        match value {
            Value::Array(values) => pending.extend(values.iter().map(|child| (child, depth + 1))),
            Value::Object(values) => {
                if values.keys().any(|key| key.len() > max_token_bytes) {
                    return Err("JSON object key exceeds configured token size");
                }
                pending.extend(values.values().map(|child| (child, depth + 1)))
            }
            Value::String(value) if value.len() > max_token_bytes => {
                return Err("JSON string exceeds configured token size");
            }
            Value::Number(value) if value.to_string().len() > max_token_bytes => {
                return Err("JSON number exceeds configured token size");
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn equality<'a>(postings: &'a [Posting], path: &str, value: &Scalar) -> Vec<&'a Posting> {
    let mut matches = postings
        .iter()
        .filter(|posting| posting.path == path && &posting.value == value)
        .collect::<Vec<_>>();
    matches.sort_by_key(|posting| (posting.line, posting.byte_offset));
    matches
}

pub fn existence<'a>(postings: &'a [Posting], path: &str) -> Vec<&'a Posting> {
    let mut matches = postings
        .iter()
        .filter(|posting| posting.path == path)
        .collect::<Vec<_>>();
    matches.sort_by_key(|posting| (posting.line, posting.byte_offset));
    matches
}

pub fn write_jsonl<W: io::Write>(mut writer: W, postings: &[&Posting]) -> io::Result<()> {
    for posting in postings {
        serde_json::to_writer(&mut writer, posting).map_err(io::Error::other)?;
        writer.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn streaming_index_preserves_lines_offsets_and_typed_values() {
        let input = b"{\"id\":3,\"tag\":\"x\"}\r\n\n{\"id\":4,\"tag\":\"x\"}\n";
        let paths = vec!["$.id".to_owned(), "$.tag".to_owned()];
        let postings = index_jsonl(Cursor::new(input), &paths, &IndexLimits::default()).unwrap();
        assert_eq!(postings.len(), 4);
        assert_eq!((postings[0].line, postings[0].byte_offset), (1, 0));
        assert_eq!((postings[2].line, postings[2].byte_offset), (3, 21));
        assert_eq!(postings[0].value, Scalar::I64(3));
    }

    #[test]
    fn rejects_oversized_lines_before_parsing_them() {
        let limits = IndexLimits {
            max_line_bytes: 4,
            ..IndexLimits::default()
        };
        assert!(index_jsonl(Cursor::new(b"{\"x\":1}\n"), &["$.x".into()], &limits).is_err());
    }

    #[test]
    fn enforces_document_depth_and_scalar_token_limits() {
        let paths = ["$.x".to_owned()];
        let depth_limited = IndexLimits {
            max_depth: 1,
            ..IndexLimits::default()
        };
        assert!(index_jsonl(Cursor::new(b"{\"x\":{\"y\":1}}"), &paths, &depth_limited).is_err());
        let token_limited = IndexLimits {
            max_token_bytes: 2,
            ..IndexLimits::default()
        };
        assert!(index_jsonl(Cursor::new(b"{\"x\":\"long\"}"), &paths, &token_limited).is_err());
    }
}
