use serde::Serialize;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::io::{self, BufRead, Write};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LatePolicy {
    Reject,
    SideOutput,
    Accept,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub max_record_bytes: usize,
    pub max_inputs: usize,
    pub max_buffer_bytes: usize,
    pub watermark: Option<i64>,
    pub late_policy: LatePolicy,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_record_bytes: 1_048_576,
            max_inputs: 128,
            max_buffer_bytes: 16_777_216,
            watermark: None,
            late_policy: LatePolicy::Reject,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Stats {
    pub merged: usize,
    pub rejected: usize,
    pub side_output: usize,
    pub malformed: usize,
    pub ordering_violations: usize,
    pub peak_buffer_bytes: usize,
    pub peak_records: usize,
}

#[derive(Debug)]
struct Entry {
    timestamp: i64,
    source: usize,
    sequence: usize,
    bytes: Vec<u8>,
}
impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        (self.timestamp, self.source, self.sequence)
            == (other.timestamp, other.source, other.sequence)
    }
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.timestamp, other.source, other.sequence).cmp(&(
            self.timestamp,
            self.source,
            self.sequence,
        ))
    }
}

struct Input<R> {
    reader: R,
    line: Vec<u8>,
    previous: Option<i64>,
    sequence: usize,
    ended: bool,
}
fn next<R: BufRead>(input: &mut Input<R>, source: usize, max: usize) -> io::Result<Option<Entry>> {
    loop {
        input.line.clear();
        let mut limited = io::Read::take(&mut input.reader, max as u64 + 1);
        let n = limited.read_until(b'\n', &mut input.line)?;
        if n == 0 {
            input.ended = true;
            return Ok(None);
        }
        if input.line.len() > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("input {source} record exceeds {max} bytes"),
            ));
        }
        let record = input.line.strip_suffix(b"\n").unwrap_or(&input.line);
        let record = record.strip_suffix(b"\r").unwrap_or(record);
        if record.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let value: Value = match serde_json::from_slice(record) {
            Ok(v) => v,
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("input {source} contains malformed JSON"),
                ))
            }
        };
        let ts = value
            .get("timestamp")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "record timestamp must be an integer",
                )
            })?;
        if input.previous.is_some_and(|p| ts < p) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("input {source} is not sorted"),
            ));
        }
        input.previous = Some(ts);
        let sequence = input.sequence;
        input.sequence += 1;
        let mut bytes = record.to_vec();
        bytes.push(b'\n');
        return Ok(Some(Entry {
            timestamp: ts,
            source,
            sequence,
            bytes,
        }));
    }
}

pub fn merge<R: BufRead, W: Write, S: Write>(
    readers: Vec<R>,
    output: &mut W,
    side: &mut S,
    config: &Config,
) -> io::Result<Stats> {
    if readers.len() > config.max_inputs {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "input count exceeds configured limit",
        ));
    }
    if config.max_record_bytes == 0 || config.max_buffer_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "record and buffer limits must be positive",
        ));
    }
    let mut inputs: Vec<_> = readers
        .into_iter()
        .map(|reader| Input {
            reader,
            line: Vec::new(),
            previous: None,
            sequence: 0,
            ended: false,
        })
        .collect();
    let mut heap = BinaryHeap::new();
    let mut buffered = 0usize;
    let mut stats = Stats::default();
    for (i, input) in inputs.iter_mut().enumerate() {
        if let Some(entry) = next(input, i, config.max_record_bytes)? {
            buffered += entry.bytes.len();
            heap.push(entry);
        }
    }
    if buffered > config.max_buffer_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "initial merge buffer exceeds configured limit",
        ));
    }
    while let Some(entry) = heap.pop() {
        buffered -= entry.bytes.len();
        let late = config.watermark.is_some_and(|w| entry.timestamp < w);
        if late {
            match config.late_policy {
                LatePolicy::Reject => stats.rejected += 1,
                LatePolicy::SideOutput => {
                    side.write_all(&entry.bytes)?;
                    stats.side_output += 1
                }
                LatePolicy::Accept => {
                    output.write_all(&entry.bytes)?;
                    stats.merged += 1
                }
            }
        } else {
            output.write_all(&entry.bytes)?;
            stats.merged += 1;
        }
        stats.peak_buffer_bytes = stats.peak_buffer_bytes.max(buffered + entry.bytes.len());
        stats.peak_records = stats.peak_records.max(heap.len() + 1);
        if !inputs[entry.source].ended {
            if let Some(next_entry) = next(
                &mut inputs[entry.source],
                entry.source,
                config.max_record_bytes,
            )? {
                buffered += next_entry.bytes.len();
                if buffered > config.max_buffer_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "merge buffer exceeds configured limit",
                    ));
                }
                heap.push(next_entry);
            }
        }
        stats.peak_buffer_bytes = stats.peak_buffer_bytes.max(buffered);
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn readers<'a>(xs: &[&'a str]) -> Vec<Cursor<&'a [u8]>> {
        xs.iter().map(|s| Cursor::new(s.as_bytes())).collect()
    }
    #[test]
    fn stable_merge_and_limits() {
        let mut out = Vec::new();
        let mut side = Vec::new();
        let s = merge(
            readers(&[
                "{\"timestamp\":1,\"x\":\"a\"}\n{\"timestamp\":3}\n",
                "{\"timestamp\":1,\"x\":\"b\"}\n{\"timestamp\":2}\n",
            ]),
            &mut out,
            &mut side,
            &Config::default(),
        )
        .unwrap();
        assert_eq!(s.merged, 4);
        let output = String::from_utf8(out).unwrap();
        assert!(output.find("a").unwrap() < output.find("b").unwrap());
        assert!(s.peak_records <= 2);
    }
    #[test]
    fn watermark_policies() {
        for (policy, merged, rejected, sided) in [
            (LatePolicy::Reject, 1, 1, 0),
            (LatePolicy::SideOutput, 1, 0, 1),
            (LatePolicy::Accept, 2, 0, 0),
        ] {
            let c = Config {
                watermark: Some(2),
                late_policy: policy,
                ..Config::default()
            };
            let mut o = Vec::new();
            let mut s = Vec::new();
            let stats = merge(
                readers(&["{\"timestamp\":1}\n{\"timestamp\":3}\n"]),
                &mut o,
                &mut s,
                &c,
            )
            .unwrap();
            assert_eq!(
                (stats.merged, stats.rejected, stats.side_output),
                (merged, rejected, sided)
            );
        }
    }
}
