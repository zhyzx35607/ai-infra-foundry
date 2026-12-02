//! Version-aware JSON Lines encoding for simulator reports.

use crate::{Report, FORMAT_VERSION};
use serde_json::Error as JsonError;
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::io::{self, BufRead, Write};

/// An invalid report stream, with the one-based line number for JSON errors.
#[derive(Debug)]
pub enum ReadReportsError {
    Io(io::Error),
    InvalidLine { line: usize, source: JsonError },
    UnsupportedVersion { line: usize, version: u32 },
}

impl Display for ReadReportsError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not read report stream: {error}"),
            Self::InvalidLine { line, source } => {
                write!(f, "invalid report JSON on line {line}: {source}")
            }
            Self::UnsupportedVersion { line, version } => write!(
                f,
                "unsupported report version {version} on line {line} (expected {FORMAT_VERSION})"
            ),
        }
    }
}

impl Error for ReadReportsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::InvalidLine { source, .. } => Some(source),
            Self::UnsupportedVersion { .. } => None,
        }
    }
}

impl From<io::Error> for ReadReportsError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Write each report as one compact JSON object followed by a newline.
pub fn write_reports<W: Write>(writer: &mut W, reports: &[Report]) -> io::Result<()> {
    for report in reports {
        serde_json::to_writer(&mut *writer, report).map_err(io::Error::other)?;
        writer.write_all(b"\n")?;
    }
    Ok(())
}

/// Read a versioned JSON Lines report stream.
///
/// Empty lines are rejected so that a truncated or hand-edited stream cannot
/// silently change the number of reported workload events.
pub fn read_reports<R: BufRead>(reader: R) -> Result<Vec<Report>, ReadReportsError> {
    let mut reports = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line_number = index + 1;
        let line = line?;
        let report: Report =
            serde_json::from_str(&line).map_err(|source| ReadReportsError::InvalidLine {
                line: line_number,
                source,
            })?;
        if report.version != FORMAT_VERSION {
            return Err(ReadReportsError::UnsupportedVersion {
                line: line_number,
                version: report.version,
            });
        }
        reports.push(report);
    }
    Ok(reports)
}
