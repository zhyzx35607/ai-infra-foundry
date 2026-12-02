use std::fmt;
use std::io::{self, Read};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    FieldStart,
    Unquoted,
    Quoted,
    QuoteClosed,
    PendingCr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CsvError {
    pub row: u64,
    pub message: String,
}
impl fmt::Display for CsvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "row {}: {}", self.row, self.message)
    }
}
impl std::error::Error for CsvError {}

/// Incremental RFC-4180-style parser. Returned records own only the current row.
pub struct CsvParser {
    state: State,
    field: Vec<u8>,
    row: Vec<Vec<u8>>,
    row_number: u64,
    record_started: bool,
}
impl Default for CsvParser {
    fn default() -> Self {
        Self::new()
    }
}
impl CsvParser {
    pub fn new() -> Self {
        Self {
            state: State::FieldStart,
            field: Vec::new(),
            row: Vec::new(),
            row_number: 1,
            record_started: false,
        }
    }
    fn finish_field(&mut self) {
        self.row.push(std::mem::take(&mut self.field));
        self.state = State::FieldStart;
    }
    fn finish_record(&mut self, out: &mut Vec<Vec<Vec<u8>>>) {
        self.finish_field();
        out.push(std::mem::take(&mut self.row));
        self.row_number += 1;
        self.record_started = false;
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Vec<Vec<u8>>>, CsvError> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.state == State::PendingCr {
                if b != b'\n' {
                    return Err(CsvError {
                        row: self.row_number,
                        message: "bare carriage return".into(),
                    });
                }
                self.finish_record(&mut out);
                continue;
            }
            self.record_started = true;
            match self.state {
                State::FieldStart => match b {
                    b'"' if self.field.is_empty() => self.state = State::Quoted,
                    b',' => self.finish_field(),
                    b'\n' => self.finish_record(&mut out),
                    b'\r' => self.state = State::PendingCr,
                    _ => {
                        self.field.push(b);
                        self.state = State::Unquoted;
                    }
                },
                State::Unquoted => match b {
                    b',' => self.finish_field(),
                    b'\n' => self.finish_record(&mut out),
                    b'\r' => self.state = State::PendingCr,
                    b'"' => {
                        return Err(CsvError {
                            row: self.row_number,
                            message: "quote in unquoted field".into(),
                        })
                    }
                    _ => self.field.push(b),
                },
                State::Quoted => {
                    if b == b'"' {
                        self.state = State::QuoteClosed;
                    } else {
                        self.field.push(b);
                    }
                }
                State::QuoteClosed => match b {
                    b'"' => {
                        self.field.push(b'"');
                        self.state = State::Quoted;
                    }
                    b',' => self.finish_field(),
                    b'\n' => self.finish_record(&mut out),
                    b'\r' => self.state = State::PendingCr,
                    _ => {
                        return Err(CsvError {
                            row: self.row_number,
                            message: "data after closing quote".into(),
                        })
                    }
                },
                State::PendingCr => unreachable!(),
            }
        }
        Ok(out)
    }
    pub fn finish(&mut self) -> Result<Option<Vec<Vec<u8>>>, CsvError> {
        if self.state == State::PendingCr {
            return Err(CsvError {
                row: self.row_number,
                message: "bare carriage return at end of input".into(),
            });
        }
        if self.state == State::Quoted {
            return Err(CsvError {
                row: self.row_number,
                message: "unterminated quoted field".into(),
            });
        }
        if !self.record_started {
            return Ok(None);
        }
        self.finish_field();
        self.record_started = false;
        Ok(Some(std::mem::take(&mut self.row)))
    }
}

#[derive(Clone, Debug)]
pub enum ValueType {
    Text,
    Integer,
    Float,
    Boolean,
}
#[derive(Clone, Debug)]
pub enum Compare {
    Eq(String),
    Ne(String),
    Gt(f64),
    Ge(f64),
    Lt(f64),
    Le(f64),
}
#[derive(Clone, Debug)]
pub struct Predicate {
    pub column: usize,
    pub value_type: ValueType,
    pub comparison: Compare,
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub projection: Vec<usize>,
    pub types: Vec<ValueType>,
    pub predicate: Option<Predicate>,
}
impl Plan {
    pub fn new(
        projection: Vec<usize>,
        types: Vec<ValueType>,
        predicate: Option<Predicate>,
    ) -> Result<Self, String> {
        if projection.len() != types.len() {
            return Err("projection/type count mismatch".into());
        }
        Ok(Self {
            projection,
            types,
            predicate,
        })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Text(String),
    Integer(i64),
    Float(f64),
    Boolean(bool),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MalformedPolicy {
    Abort,
    Skip,
}
#[derive(Clone, Debug, Default)]
pub struct Counters {
    pub rows: u64,
    pub emitted: u64,
    pub malformed: u64,
    pub bytes: u64,
}
#[derive(Debug)]
pub struct RowError {
    pub row: u64,
    pub message: String,
}
impl fmt::Display for RowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "row {}: {}", self.row, self.message)
    }
}
impl std::error::Error for RowError {}

fn convert(bytes: &[u8], ty: &ValueType, row: u64) -> Result<Cell, RowError> {
    let s = std::str::from_utf8(bytes).map_err(|_| RowError {
        row,
        message: "field is not UTF-8".into(),
    })?;
    let error = || RowError {
        row,
        message: format!("cannot convert {s:?} to {ty:?}"),
    };
    match ty {
        ValueType::Text => Ok(Cell::Text(s.to_owned())),
        ValueType::Integer => s.parse().map(Cell::Integer).map_err(|_| error()),
        ValueType::Float => s.parse().map(Cell::Float).map_err(|_| error()),
        ValueType::Boolean => s.parse().map(Cell::Boolean).map_err(|_| error()),
    }
}
fn passes(cell: &Cell, c: &Compare) -> bool {
    match (cell, c) {
        (Cell::Text(v), Compare::Eq(x)) => v == x,
        (Cell::Text(v), Compare::Ne(x)) => v != x,
        (Cell::Integer(v), Compare::Gt(x)) => (*v as f64) > *x,
        (Cell::Integer(v), Compare::Ge(x)) => (*v as f64) >= *x,
        (Cell::Integer(v), Compare::Lt(x)) => (*v as f64) < *x,
        (Cell::Integer(v), Compare::Le(x)) => (*v as f64) <= *x,
        (Cell::Float(v), Compare::Gt(x)) => *v > *x,
        (Cell::Float(v), Compare::Ge(x)) => *v >= *x,
        (Cell::Float(v), Compare::Lt(x)) => *v < *x,
        (Cell::Float(v), Compare::Le(x)) => *v <= *x,
        (Cell::Boolean(v), Compare::Eq(x)) => v.to_string() == *x,
        (Cell::Boolean(v), Compare::Ne(x)) => v.to_string() != *x,
        _ => false,
    }
}
fn execute_row(record: &[Vec<u8>], plan: &Plan, row: u64) -> Result<Option<Vec<Cell>>, RowError> {
    if let Some(p) = &plan.predicate {
        let field = record.get(p.column).ok_or_else(|| RowError {
            row,
            message: format!("missing predicate column {}", p.column),
        })?;
        let value = convert(field, &p.value_type, row)?;
        if !passes(&value, &p.comparison) {
            return Ok(None);
        }
    }
    let mut projected = Vec::with_capacity(plan.projection.len());
    for (&index, ty) in plan.projection.iter().zip(&plan.types) {
        let field = record.get(index).ok_or_else(|| RowError {
            row,
            message: format!("missing projected column {index}"),
        })?;
        projected.push(convert(field, ty, row)?);
    }
    Ok(Some(projected))
}

pub fn run<R: Read, F: FnMut(Vec<Cell>)>(
    reader: R,
    chunk_size: usize,
    plan: &Plan,
    policy: MalformedPolicy,
    mut emit: F,
) -> io::Result<Counters> {
    if chunk_size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "chunk size must be positive",
        ));
    }
    let mut input = reader;
    let mut parser = CsvParser::new();
    let mut buffer = vec![0; chunk_size];
    let mut counters = Counters::default();
    let mut row_no = 0u64;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        counters.bytes += n as u64;
        let records = parser
            .feed(&buffer[..n])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        for record in records {
            row_no += 1;
            counters.rows += 1;
            match execute_row(&record, plan, row_no) {
                Ok(Some(out)) => {
                    emit(out);
                    counters.emitted += 1;
                }
                Ok(None) => {}
                Err(e) => {
                    counters.malformed += 1;
                    if policy == MalformedPolicy::Abort {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                    }
                }
            }
        }
    }
    if let Some(record) = parser
        .finish()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
    {
        row_no += 1;
        counters.rows += 1;
        match execute_row(&record, plan, row_no) {
            Ok(Some(out)) => {
                emit(out);
                counters.emitted += 1;
            }
            Ok(None) => {}
            Err(e) => {
                counters.malformed += 1;
                if policy == MalformedPolicy::Abort {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                }
            }
        }
    }
    Ok(counters)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_chunk_boundary_handles_quotes_and_crlf() {
        let input = b"1,\"a,\"\"b\"\"\r\nc\",7\r\n2,z,8\r\n";
        for size in 1..=input.len() {
            let mut p = CsvParser::new();
            let mut rows = Vec::new();
            for chunk in input.chunks(size) {
                rows.extend(p.feed(chunk).unwrap());
            }
            if let Some(row) = p.finish().unwrap() {
                rows.push(row);
            }
            assert_eq!(
                rows,
                vec![
                    vec![b"1".to_vec(), b"a,\"b\"\r\nc".to_vec(), b"7".to_vec()],
                    vec![b"2".to_vec(), b"z".to_vec(), b"8".to_vec()]
                ]
            );
        }
    }
    #[test]
    fn projection_filter_and_skip_policy_report_rows() {
        let plan = Plan::new(
            vec![0, 1],
            vec![ValueType::Integer, ValueType::Text],
            Some(Predicate {
                column: 0,
                value_type: ValueType::Integer,
                comparison: Compare::Ge(2.0),
            }),
        )
        .unwrap();
        let mut output = Vec::new();
        let counts = run(
            &b"1,a\n2,b\nno,c\n3\n"[..],
            2,
            &plan,
            MalformedPolicy::Skip,
            |r| output.push(r),
        )
        .unwrap();
        assert_eq!(counts.rows, 4);
        assert_eq!(counts.emitted, 1);
        assert_eq!(counts.malformed, 2);
        assert_eq!(output, vec![vec![Cell::Integer(2), Cell::Text("b".into())]]);
    }
    #[test]
    fn malformed_csv_is_rejected() {
        let mut p = CsvParser::new();
        assert!(p.feed(b"x\"y").is_err());
    }
}
