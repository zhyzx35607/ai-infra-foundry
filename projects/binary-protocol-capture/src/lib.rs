use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::{self, Read};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    Big,
    Little,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub length_offset: usize,
    pub length_width: usize,
    pub endian: Endian,
    pub max_frame: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            length_offset: 0,
            length_width: 4,
            endian: Endian::Big,
            max_frame: 16 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Frame {
        version: u8,
        index: u64,
        start_offset: u64,
        end_offset: u64,
        length: u64,
        sha256: String,
    },
    Error {
        version: u8,
        offset: u64,
        code: String,
        message: String,
        fatal: bool,
    },
    Recovery {
        version: u8,
        offset: u64,
        action: String,
        skipped_bytes: u64,
    },
}

#[derive(Debug)]
pub enum DecodeError {
    Io(io::Error),
    Config(String),
    OffsetOverflow,
}
impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DecodeError {}
impl From<io::Error> for DecodeError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn read_exact_count<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match reader.read(&mut buf[n..])? {
            0 => break,
            count => n += count,
        }
    }
    Ok(n)
}

fn parse_length(bytes: &[u8], endian: Endian) -> u64 {
    match endian {
        Endian::Big => bytes.iter().fold(0u64, |v, b| (v << 8) | u64::from(*b)),
        Endian::Little => bytes
            .iter()
            .rev()
            .fold(0u64, |v, b| (v << 8) | u64::from(*b)),
    }
}

/// Decodes records shaped as `[length-field ...][payload]`. The length field counts payload bytes.
/// Payload bytes are consumed in fixed-size chunks and never retained in memory.
pub fn decode<R: Read, F: FnMut(Record)>(
    mut reader: R,
    config: &Config,
    mut emit: F,
) -> Result<(), DecodeError> {
    if !(1..=8).contains(&config.length_width)
        || config
            .length_offset
            .checked_add(config.length_width)
            .is_none()
    {
        return Err(DecodeError::Config(
            "length width must be 1..=8 and header range must not overflow".into(),
        ));
    }
    let header_len = config.length_offset + config.length_width;
    let mut offset = 0u64;
    let mut index = 0u64;
    loop {
        let start = offset;
        let mut header = vec![0u8; header_len];
        let got = read_exact_count(&mut reader, &mut header)?;
        if got == 0 {
            return Ok(());
        }
        offset = offset
            .checked_add(got as u64)
            .ok_or(DecodeError::OffsetOverflow)?;
        if got < header_len {
            emit(Record::Error {
                version: 1,
                offset: start,
                code: "truncated_length_field".into(),
                message: format!("received {got} of {header_len} header bytes"),
                fatal: true,
            });
            emit(Record::Recovery {
                version: 1,
                offset: start,
                action: "stop_framing".into(),
                skipped_bytes: got as u64,
            });
            return Ok(());
        }
        let len = parse_length(&header[config.length_offset..header_len], config.endian);
        let next_index = index.checked_add(1).ok_or(DecodeError::OffsetOverflow)?;
        if len > config.max_frame {
            emit(Record::Error {
                version: 1,
                offset: start,
                code: "frame_too_large".into(),
                message: format!("declared {len} bytes, maximum is {}", config.max_frame),
                fatal: false,
            });
            let mut remaining = len;
            let mut scratch = [0u8; 8192];
            let mut skipped = 0u64;
            while remaining > 0 {
                let take = remaining.min(scratch.len() as u64) as usize;
                let n = read_exact_count(&mut reader, &mut scratch[..take])?;
                skipped = skipped
                    .checked_add(n as u64)
                    .ok_or(DecodeError::OffsetOverflow)?;
                remaining -= n as u64;
                if n < take {
                    break;
                }
            }
            offset = offset
                .checked_add(skipped)
                .ok_or(DecodeError::OffsetOverflow)?;
            let complete = skipped == len;
            emit(Record::Recovery {
                version: 1,
                offset: start,
                action: if complete {
                    "skip_known_frame"
                } else {
                    "stop_truncated_frame"
                }
                .into(),
                skipped_bytes: skipped,
            });
            if !complete {
                emit(Record::Error {
                    version: 1,
                    offset,
                    code: "truncated_oversized_frame".into(),
                    message: format!("received {skipped} of {len} payload bytes"),
                    fatal: true,
                });
                return Ok(());
            }
            index = next_index;
            continue;
        }
        let mut remaining = len;
        let mut hash = Sha256::new();
        let mut scratch = [0u8; 8192];
        let mut actual = 0u64;
        while remaining > 0 {
            let take = remaining.min(scratch.len() as u64) as usize;
            let n = read_exact_count(&mut reader, &mut scratch[..take])?;
            hash.update(&scratch[..n]);
            actual = actual
                .checked_add(n as u64)
                .ok_or(DecodeError::OffsetOverflow)?;
            remaining -= n as u64;
            if n < take {
                break;
            }
        }
        offset = offset
            .checked_add(actual)
            .ok_or(DecodeError::OffsetOverflow)?;
        if actual != len {
            emit(Record::Error {
                version: 1,
                offset: start,
                code: "truncated_payload".into(),
                message: format!("received {actual} of {len} payload bytes"),
                fatal: true,
            });
            emit(Record::Recovery {
                version: 1,
                offset: start,
                action: "stop_truncated_frame".into(),
                skipped_bytes: actual,
            });
            return Ok(());
        }
        emit(Record::Frame {
            version: 1,
            index: next_index,
            start_offset: start,
            end_offset: offset,
            length: len,
            sha256: format!("{:x}", hash.finalize()),
        });
        index = next_index;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    struct Chunks {
        inner: Cursor<Vec<u8>>,
        max: usize,
    }
    impl Read for Chunks {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let limit = out.len().min(self.max);
            self.inner.read(&mut out[..limit])
        }
    }

    #[test]
    fn partial_reads_and_offsets_are_stable() {
        let mut records = Vec::new();
        decode(
            Chunks {
                inner: Cursor::new(vec![0, 0, 0, 3, 1, 2, 3, 0, 0, 0, 1, 9]),
                max: 2,
            },
            &Config::default(),
            |r| records.push(r),
        )
        .unwrap();
        assert!(matches!(
            &records[0],
            Record::Frame {
                start_offset: 0,
                end_offset: 7,
                length: 3,
                ..
            }
        ));
        assert!(matches!(
            &records[1],
            Record::Frame {
                start_offset: 7,
                end_offset: 12,
                length: 1,
                ..
            }
        ));
    }

    #[test]
    fn oversized_known_frame_is_skipped_then_decoding_resumes() {
        let mut records = Vec::new();
        let config = Config {
            max_frame: 2,
            ..Config::default()
        };
        decode(
            Cursor::new(vec![0, 0, 0, 3, 1, 2, 3, 0, 0, 0, 0]),
            &config,
            |r| records.push(r),
        )
        .unwrap();
        assert!(
            matches!(&records[0], Record::Error { code, fatal: false, .. } if code == "frame_too_large")
        );
        assert!(matches!(
            &records[2],
            Record::Frame {
                start_offset: 7,
                length: 0,
                ..
            }
        ));
    }

    #[test]
    fn truncated_tail_is_reported() {
        let mut records = Vec::new();
        decode(Cursor::new(vec![0, 0, 0, 4, 1]), &Config::default(), |r| {
            records.push(r)
        })
        .unwrap();
        assert!(
            matches!(&records[0], Record::Error { code, fatal: true, .. } if code == "truncated_payload")
        );
    }
}
