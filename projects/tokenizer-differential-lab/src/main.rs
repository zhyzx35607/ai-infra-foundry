use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::{Command, Stdio};

const CONTRACT_VERSION: u32 = 1;

#[derive(Debug, Deserialize, Serialize)]
struct InputRecord {
    version: u32,
    id: String,
    text: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Token {
    id: u64,
    start: usize,
    end: usize,
    #[serde(default)]
    special: bool,
}

#[derive(Debug, Deserialize, Serialize)]
struct Tokenized {
    version: u32,
    tokens: Vec<Token>,
}

#[derive(Debug, Serialize)]
struct Finding {
    version: u32,
    id: String,
    reference_token_count: usize,
    candidate_token_count: usize,
    token_count_delta: i64,
    first_divergence: Option<usize>,
    token_differences: Vec<TokenDifference>,
    id_changes: usize,
    offset_mismatches: usize,
    special_token_discrepancies: usize,
    reference_offsets_valid: bool,
    candidate_offsets_valid: bool,
}

#[derive(Debug, Serialize)]
struct TokenDifference {
    index: usize,
    reference: Option<Token>,
    candidate: Option<Token>,
}

#[derive(Default, Serialize)]
struct Summary {
    version: u32,
    records: u64,
    changed_records: u64,
    reference_tokens: u64,
    candidate_tokens: u64,
    token_count_delta: i64,
    id_changes: u64,
    offset_mismatches: u64,
    special_token_discrepancies: u64,
    records_with_first_divergence: BTreeMap<usize, u64>,
}

struct Adapter {
    child: std::process::Child,
    input: BufWriter<std::process::ChildStdin>,
    output: BufReader<std::process::ChildStdout>,
    name: String,
}

impl Adapter {
    fn new(name: &str, command: &str, args: &[String]) -> io::Result<Self> {
        let mut child = Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        Ok(Self {
            input: BufWriter::new(child.stdin.take().expect("piped stdin")),
            output: BufReader::new(child.stdout.take().expect("piped stdout")),
            child,
            name: name.to_owned(),
        })
    }

    fn tokenize(&mut self, record: &InputRecord) -> Result<Tokenized, String> {
        serde_json::to_writer(&mut self.input, record).map_err(|e| e.to_string())?;
        self.input.write_all(b"\n").map_err(|e| e.to_string())?;
        self.input.flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        if self
            .output
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Err(format!("adapter {} closed stdout", self.name));
        }
        let value: Tokenized = serde_json::from_str(&line)
            .map_err(|e| format!("adapter {} response: {e}", self.name))?;
        if value.version != CONTRACT_VERSION {
            return Err(format!(
                "adapter {} returned unsupported version {}",
                self.name, value.version
            ));
        }
        Ok(value)
    }
}

fn offsets_valid(tokens: &[Token], text_len: usize) -> bool {
    let mut previous = 0;
    tokens.iter().all(|token| {
        let valid = token.start <= token.end && token.end <= text_len && token.start >= previous;
        previous = token.end;
        valid
    })
}

fn read_bounded_line(
    reader: &mut dyn BufRead,
    line: &mut String,
    remaining: u64,
) -> io::Result<usize> {
    let mut bytes = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let length = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        let take = length.min(
            (remaining as usize)
                .saturating_add(1)
                .saturating_sub(bytes.len()),
        );
        bytes.extend_from_slice(&available[..take]);
        let has_newline = available.get(take.saturating_sub(1)) == Some(&b'\n');
        reader.consume(take);
        if bytes.len() as u64 > remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "input exceeded byte limit",
            ));
        }
        if has_newline || take < length {
            break;
        }
    }
    let length = bytes.len();
    *line = String::from_utf8(bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(length)
}

fn compare(id: String, text: &str, left: &[Token], right: &[Token]) -> Finding {
    let common = left.len().min(right.len());
    let mut first = None;
    let mut id_changes = 0;
    let mut offset_mismatches = 0;
    let mut special = 0;
    let mut token_differences = Vec::new();
    for index in 0..common {
        let a = &left[index];
        let b = &right[index];
        let id_diff = a.id != b.id;
        let offset_diff = a.start != b.start || a.end != b.end;
        let special_diff = a.special != b.special;
        if id_diff {
            id_changes += 1;
        }
        if offset_diff {
            offset_mismatches += 1;
        }
        if special_diff {
            special += 1;
        }
        if (id_diff || offset_diff || special_diff) && first.is_none() {
            first = Some(index);
        }
        if id_diff || offset_diff || special_diff {
            token_differences.push(TokenDifference {
                index,
                reference: Some(a.clone()),
                candidate: Some(b.clone()),
            });
        }
    }
    if left.len() != right.len() {
        if first.is_none() {
            first = Some(common);
        }
        for index in common..left.len().max(right.len()) {
            token_differences.push(TokenDifference {
                index,
                reference: left.get(index).cloned(),
                candidate: right.get(index).cloned(),
            });
        }
    }
    Finding {
        version: CONTRACT_VERSION,
        id,
        reference_token_count: left.len(),
        candidate_token_count: right.len(),
        token_count_delta: right.len() as i64 - left.len() as i64,
        first_divergence: first,
        token_differences,
        id_changes,
        offset_mismatches,
        special_token_discrepancies: special,
        reference_offsets_valid: offsets_valid(left, text.len()),
        candidate_offsets_valid: offsets_valid(right, text.len()),
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 6 || args[1] != "compare" {
        return Err("usage: tokenizer-diff compare --reference NAME COMMAND [ARG...] --candidate NAME COMMAND [ARG...] --input FILE --max-records N --max-bytes N [--summary-only]".into());
    }
    let mut i = 2;
    let mut ref_name = None;
    let mut ref_cmd = None;
    let mut ref_args = Vec::new();
    let mut cand_name = None;
    let mut cand_cmd = None;
    let mut cand_args = Vec::new();
    let mut input_path = None;
    let mut max_records = 100_000u64;
    let mut max_bytes = 64 * 1024 * 1024u64;
    let mut summary_only = false;
    while i < args.len() {
        match args[i].as_str() {
            "--reference" | "--candidate" => {
                let target = args[i].as_str();
                if i + 2 >= args.len() {
                    return Err(format!("{} requires NAME COMMAND", target));
                }
                let name = args[i + 1].clone();
                let command = args[i + 2].clone();
                i += 3;
                let mut extra = Vec::new();
                while i < args.len() && !args[i].starts_with("--") {
                    extra.push(args[i].clone());
                    i += 1;
                }
                if target == "--reference" {
                    ref_name = Some(name);
                    ref_cmd = Some(command);
                    ref_args = extra;
                } else {
                    cand_name = Some(name);
                    cand_cmd = Some(command);
                    cand_args = extra;
                }
            }
            "--input" => {
                input_path = args.get(i + 1).cloned();
                i += 2;
            }
            "--max-records" => {
                max_records = args
                    .get(i + 1)
                    .ok_or("missing max-records")?
                    .parse()
                    .map_err(|_| "invalid max-records")?;
                i += 2;
            }
            "--max-bytes" => {
                max_bytes = args
                    .get(i + 1)
                    .ok_or("missing max-bytes")?
                    .parse()
                    .map_err(|_| "invalid max-bytes")?;
                i += 2;
            }
            "--summary-only" => {
                summary_only = true;
                i += 1;
            }
            option => return Err(format!("unknown option {option}")),
        }
    }
    if max_records == 0 || max_bytes == 0 {
        return Err("limits must be positive".into());
    }
    let mut reference = Adapter::new(
        ref_name.as_deref().ok_or("missing --reference")?,
        ref_cmd.as_deref().ok_or("missing --reference")?,
        &ref_args,
    )
    .map_err(|e| e.to_string())?;
    let mut candidate = Adapter::new(
        cand_name.as_deref().ok_or("missing --candidate")?,
        cand_cmd.as_deref().ok_or("missing --candidate")?,
        &cand_args,
    )
    .map_err(|e| e.to_string())?;
    let mut source: Box<dyn BufRead> = match input_path.as_deref() {
        Some("-") | None => Box::new(BufReader::new(io::stdin())),
        Some(path) => Box::new(BufReader::new(File::open(path).map_err(|e| e.to_string())?)),
    };
    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());
    let mut summary = Summary {
        version: CONTRACT_VERSION,
        ..Summary::default()
    };
    let mut line = String::new();
    let mut consumed = 0u64;
    while summary.records < max_records {
        line.clear();
        let n = read_bounded_line(
            source.as_mut(),
            &mut line,
            max_bytes.saturating_sub(consumed),
        )
        .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        consumed += n as u64;
        if consumed > max_bytes {
            return Err(format!("input exceeded byte limit {max_bytes}"));
        }
        if line.trim().is_empty() {
            continue;
        }
        let record: InputRecord = serde_json::from_str(&line)
            .map_err(|e| format!("input record {}: {e}", summary.records + 1))?;
        if record.version != CONTRACT_VERSION {
            return Err(format!(
                "record {} has unsupported version {}",
                record.id, record.version
            ));
        }
        let left = reference.tokenize(&record)?;
        let right = candidate.tokenize(&record)?;
        let finding = compare(record.id, &record.text, &left.tokens, &right.tokens);
        summary.records += 1;
        summary.reference_tokens += finding.reference_token_count as u64;
        summary.candidate_tokens += finding.candidate_token_count as u64;
        summary.token_count_delta += finding.token_count_delta;
        summary.id_changes += finding.id_changes as u64;
        summary.offset_mismatches += finding.offset_mismatches as u64;
        summary.special_token_discrepancies += finding.special_token_discrepancies as u64;
        if let Some(index) = finding.first_divergence {
            summary.changed_records += 1;
            *summary
                .records_with_first_divergence
                .entry(index)
                .or_default() += 1;
        }
        if !summary_only {
            serde_json::to_writer(&mut output, &finding).map_err(|e| e.to_string())?;
            output.write_all(b"\n").map_err(|e| e.to_string())?;
        }
    }
    if summary.records == max_records {
        line.clear();
        if source.read_line(&mut line).map_err(|e| e.to_string())? > 0 {
            return Err(format!("input exceeded record limit {max_records}"));
        }
    }
    serde_json::to_writer(&mut output, &summary).map_err(|e| e.to_string())?;
    output.write_all(b"\n").map_err(|e| e.to_string())?;
    output.flush().map_err(|e| e.to_string())?;
    drop(reference.input);
    drop(candidate.input);
    let a = reference.child.wait().map_err(|e| e.to_string())?;
    let b = candidate.child.wait().map_err(|e| e.to_string())?;
    if !a.success() || !b.success() {
        return Err("tokenizer adapter exited unsuccessfully".into());
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("tokenizer-diff: {error}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::{compare, offsets_valid, Token};

    #[test]
    fn comparison_reports_first_token_and_each_drift_dimension() {
        let reference = [
            Token {
                id: 4,
                start: 0,
                end: 2,
                special: false,
            },
            Token {
                id: 8,
                start: 3,
                end: 5,
                special: true,
            },
        ];
        let candidate = [
            Token {
                id: 4,
                start: 0,
                end: 2,
                special: false,
            },
            Token {
                id: 9,
                start: 4,
                end: 5,
                special: false,
            },
        ];
        let result = compare("r".into(), "a bcd", &reference, &candidate);
        assert_eq!(result.first_divergence, Some(1));
        assert_eq!(result.id_changes, 1);
        assert_eq!(result.offset_mismatches, 1);
        assert_eq!(result.special_token_discrepancies, 1);
        assert!(result.reference_offsets_valid && result.candidate_offsets_valid);
    }

    #[test]
    fn offsets_must_be_ordered_and_within_utf8_bytes() {
        let tokens = [
            Token {
                id: 1,
                start: 0,
                end: 2,
                special: false,
            },
            Token {
                id: 2,
                start: 1,
                end: 3,
                special: false,
            },
        ];
        assert!(!offsets_valid(&tokens, 3));
    }
}
