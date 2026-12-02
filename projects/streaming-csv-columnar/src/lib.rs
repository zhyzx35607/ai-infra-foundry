use std::io::{self, BufRead};

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    I64,
    F64,
    Bool,
    String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub kind: Type,
    pub nullable: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Column {
    I64(Vec<Option<i64>>),
    F64(Vec<Option<f64>>),
    Bool(Vec<Option<bool>>),
    String(Vec<Option<String>>),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub columns: Vec<Column>,
    pub rows: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub record: u64,
    pub column: String,
    pub message: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub records: u64,
    pub rows: u64,
    pub conversion_errors: u64,
    pub malformed_records: u64,
}
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_record_bytes: usize,
    pub batch_rows: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_record_bytes: 1024 * 1024,
            batch_rows: 4096,
        }
    }
}
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(&'static str),
    RecordTooLong { record: u64, limit: usize },
    Malformed { record: u64, message: String },
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Invalid(s) => write!(f, "invalid configuration: {s}"),
            Self::RecordTooLong { record, limit } => {
                write!(f, "record {record} exceeds {limit} bytes")
            }
            Self::Malformed { record, message } => {
                write!(f, "malformed record {record}: {message}")
            }
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

// Reads one logical record at a time, retaining at most max_record_bytes plus a
// single byte used to detect overflow. Newlines inside quoted fields are data.
fn read_record<R: BufRead>(r: &mut R, limit: usize, number: u64) -> Result<Option<Vec<u8>>, Error> {
    let mut out = Vec::new();
    let mut quoted = false;
    let mut started = false;
    loop {
        let available = r.fill_buf()?;
        if available.is_empty() {
            if !started {
                return Ok(None);
            }
            if quoted {
                return Err(Error::Malformed {
                    record: number,
                    message: "unterminated quoted field".into(),
                });
            }
            return Ok(Some(out));
        }
        let mut consumed = 0;
        while consumed < available.len() {
            let byte = available[consumed];
            consumed += 1;
            started = true;
            if out.len() == limit {
                r.consume(consumed);
                return Err(Error::RecordTooLong {
                    record: number,
                    limit,
                });
            }
            out.push(byte);
            if byte == b'"' {
                // A quote followed by another quote is an escape; defer deciding
                // whether this quote closes the field until the next byte.
                let next = available.get(consumed).copied();
                if quoted && next == Some(b'"') {
                    if out.len() == limit {
                        r.consume(consumed + 1);
                        return Err(Error::RecordTooLong {
                            record: number,
                            limit,
                        });
                    }
                    out.push(b'"');
                    consumed += 1;
                } else {
                    quoted = !quoted;
                }
            } else if byte == b'\n' && !quoted {
                r.consume(consumed);
                return Ok(Some(out));
            }
        }
        r.consume(consumed);
    }
}

fn tokenize(record: &[u8], number: u64) -> Result<Vec<String>, Error> {
    let mut fields = Vec::new();
    let mut field = Vec::new();
    let mut quoted = false;
    let mut closed = false;
    let mut i = 0;
    while i < record.len() {
        let b = record[i];
        if quoted {
            if b == b'"' {
                if record.get(i + 1) == Some(&b'"') {
                    field.push(b'"');
                    i += 1;
                } else {
                    quoted = false;
                    closed = true;
                }
            } else {
                field.push(b);
            }
        } else if b == b',' {
            fields.push(decode_field(std::mem::take(&mut field), number)?);
            closed = false;
        } else if b == b'"' && field.is_empty() && !closed {
            quoted = true;
        } else if (b == b'\n' || b == b'\r') && i + 1 == record.len() {
        } else if closed {
            return Err(Error::Malformed {
                record: number,
                message: "characters after closing quote".into(),
            });
        } else {
            field.push(b);
        }
        i += 1;
    }
    if quoted {
        return Err(Error::Malformed {
            record: number,
            message: "unterminated quoted field".into(),
        });
    }
    fields.push(decode_field(field, number)?);
    Ok(fields)
}
fn decode_field(bytes: Vec<u8>, number: u64) -> Result<String, Error> {
    String::from_utf8(bytes).map_err(|_| Error::Malformed {
        record: number,
        message: "field is not UTF-8".into(),
    })
}

pub fn scan<R: BufRead, F: FnMut(Batch)>(
    mut reader: R,
    schema: &[Field],
    limits: &Limits,
    mut emit: F,
) -> Result<(Stats, Vec<Diagnostic>), Error> {
    if schema.is_empty() {
        return Err(Error::Invalid("schema must contain at least one column"));
    }
    if limits.max_record_bytes == 0 || limits.batch_rows == 0 {
        return Err(Error::Invalid("record and batch limits must be positive"));
    }
    let mut stats = Stats::default();
    let mut diagnostics = Vec::new();
    let mut columns = make_columns(schema);
    let mut nrows = 0;
    while let Some(raw) = read_record(&mut reader, limits.max_record_bytes, stats.records + 1)? {
        stats.records += 1;
        let fields = tokenize(&raw, stats.records)?;
        if fields.len() != schema.len() {
            stats.malformed_records += 1;
            return Err(Error::Malformed {
                record: stats.records,
                message: format!("expected {} fields, found {}", schema.len(), fields.len()),
            });
        }
        for (idx, (field, spec)) in fields.iter().zip(schema).enumerate() {
            let value = if field.is_empty() && spec.nullable {
                None
            } else {
                match convert(field, &spec.kind) {
                    Ok(v) => Some(v),
                    Err(msg) => {
                        stats.conversion_errors += 1;
                        diagnostics.push(Diagnostic {
                            record: stats.records,
                            column: spec.name.clone(),
                            message: msg,
                        });
                        None
                    }
                }
            };
            if field.is_empty() && !spec.nullable {
                stats.conversion_errors += 1;
                diagnostics.push(Diagnostic {
                    record: stats.records,
                    column: spec.name.clone(),
                    message: "empty value in non-nullable column".into(),
                });
            }
            push_value(&mut columns[idx], value);
        }
        nrows += 1;
        stats.rows += 1;
        if nrows == limits.batch_rows {
            emit(Batch {
                columns,
                rows: nrows,
            });
            columns = make_columns(schema);
            nrows = 0;
        }
    }
    if nrows > 0 {
        emit(Batch {
            columns,
            rows: nrows,
        });
    }
    Ok((stats, diagnostics))
}
fn make_columns(schema: &[Field]) -> Vec<Column> {
    schema
        .iter()
        .map(|f| match f.kind {
            Type::I64 => Column::I64(Vec::new()),
            Type::F64 => Column::F64(Vec::new()),
            Type::Bool => Column::Bool(Vec::new()),
            Type::String => Column::String(Vec::new()),
        })
        .collect()
}
#[derive(Clone)]
enum Value {
    I64(i64),
    F64(f64),
    Bool(bool),
    String(String),
}
fn convert(s: &str, kind: &Type) -> Result<Value, String> {
    match kind {
        Type::I64 => s
            .parse()
            .map(Value::I64)
            .map_err(|_| "invalid integer".into()),
        Type::F64 => s
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .map(Value::F64)
            .ok_or_else(|| "invalid finite float".into()),
        Type::Bool => match s.to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(Value::Bool(true)),
            "false" | "0" => Ok(Value::Bool(false)),
            _ => Err("invalid boolean (expected true/false or 1/0)".into()),
        },
        Type::String => Ok(Value::String(s.into())),
    }
}
fn push_value(column: &mut Column, value: Option<Value>) {
    match column {
        Column::I64(v) => v.push(match value {
            Some(Value::I64(x)) => Some(x),
            _ => None,
        }),
        Column::F64(v) => v.push(match value {
            Some(Value::F64(x)) => Some(x),
            _ => None,
        }),
        Column::Bool(v) => v.push(match value {
            Some(Value::Bool(x)) => Some(x),
            _ => None,
        }),
        Column::String(v) => v.push(match value {
            Some(Value::String(x)) => Some(x),
            _ => None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn schema() -> Vec<Field> {
        vec![
            Field {
                name: "id".into(),
                kind: Type::I64,
                nullable: false,
            },
            Field {
                name: "note".into(),
                kind: Type::String,
                nullable: true,
            },
            Field {
                name: "ok".into(),
                kind: Type::Bool,
                nullable: false,
            },
        ]
    }
    #[test]
    fn quoted_delimiter_newline_conversion_and_batch_bounds() {
        let input = b"1,\"a,b\",true\n2,\"line1\nline2\",no\n3,,false\n";
        let mut batches = Vec::new();
        let (s, d) = scan(
            Cursor::new(input),
            &schema(),
            &Limits {
                max_record_bytes: 64,
                batch_rows: 2,
            },
            |b| batches.push(b),
        )
        .unwrap();
        assert_eq!(s.rows, 3);
        assert_eq!(s.conversion_errors, 1);
        assert_eq!(
            batches.iter().map(|b| b.rows).collect::<Vec<_>>(),
            vec![2, 1]
        );
        assert_eq!(d[0].column, "ok");
        assert_eq!(batches[1].columns[1], Column::String(vec![None]));
    }
    #[test]
    fn malformed_and_limits_are_reported() {
        assert!(matches!(
            scan(
                Cursor::new(b"1,\"bad\n"),
                &schema(),
                &Limits::default(),
                |_| {}
            ),
            Err(Error::Malformed { .. })
        ));
        assert!(matches!(
            scan(
                Cursor::new(b"123456789,ok,true\n"),
                &schema(),
                &Limits {
                    max_record_bytes: 5,
                    batch_rows: 2
                },
                |_| {}
            ),
            Err(Error::RecordTooLong { .. })
        ));
        assert!(matches!(
            scan(
                Cursor::new(b"1,ok\n"),
                &schema(),
                &Limits::default(),
                |_| {}
            ),
            Err(Error::Malformed { .. })
        ));
    }
}
