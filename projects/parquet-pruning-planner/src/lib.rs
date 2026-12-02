use parquet::file::{
    reader::{FileReader, SerializedFileReader},
    statistics::Statistics,
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Eq { column: String, value: Scalar },
    Lt { column: String, value: Scalar },
    Le { column: String, value: Scalar },
    Gt { column: String, value: Scalar },
    Ge { column: String, value: Scalar },
    IsNull { column: String },
    IsNotNull { column: String },
    And { predicates: Vec<Predicate> },
}
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Number(f64),
    Text(String),
    Bool(bool),
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub file: String,
    pub total_row_groups: usize,
    pub selected_row_groups: usize,
    pub total_scan_bytes: i64,
    pub estimated_scan_bytes: i64,
    pub row_groups: Vec<GroupReport>,
}
#[derive(Debug, Clone, Serialize)]
pub struct GroupReport {
    pub index: usize,
    pub row_count: i64,
    pub scan_bytes: i64,
    pub selected: bool,
    pub evidence: Vec<Evidence>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Evidence {
    pub column: String,
    pub decision: String,
    pub reason: String,
}

fn flatten<'a>(p: &'a Predicate, out: &mut Vec<&'a Predicate>) {
    match p {
        Predicate::And { predicates } => {
            for child in predicates {
                flatten(child, out);
            }
        }
        _ => out.push(p),
    }
}
fn compare(a: &Scalar, b: &Scalar) -> Option<Ordering> {
    match (a, b) {
        (Scalar::Number(x), Scalar::Number(y)) => x.partial_cmp(y),
        (Scalar::Text(x), Scalar::Text(y)) => Some(x.cmp(y)),
        (Scalar::Bool(x), Scalar::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}
fn values(p: &Predicate) -> Option<(&str, &Scalar, &str)> {
    match p {
        Predicate::Eq { column, value } => Some((column, value, "eq")),
        Predicate::Lt { column, value } => Some((column, value, "lt")),
        Predicate::Le { column, value } => Some((column, value, "le")),
        Predicate::Gt { column, value } => Some((column, value, "gt")),
        Predicate::Ge { column, value } => Some((column, value, "ge")),
        _ => None,
    }
}
fn decode(s: &Statistics) -> Option<(Scalar, Scalar, Option<i64>)> {
    match s {
        Statistics::Int32(v) => Some((
            Scalar::Number(*v.min_opt()? as f64),
            Scalar::Number(*v.max_opt()? as f64),
            v.null_count_opt().map(|n| n as i64),
        )),
        Statistics::Int64(v) => Some((
            Scalar::Number(*v.min_opt()? as f64),
            Scalar::Number(*v.max_opt()? as f64),
            v.null_count_opt().map(|n| n as i64),
        )),
        Statistics::Float(v) => Some((
            Scalar::Number(*v.min_opt()? as f64),
            Scalar::Number(*v.max_opt()? as f64),
            v.null_count_opt().map(|n| n as i64),
        )),
        Statistics::Double(v) => Some((
            Scalar::Number(*v.min_opt()?),
            Scalar::Number(*v.max_opt()?),
            v.null_count_opt().map(|n| n as i64),
        )),
        Statistics::Boolean(v) => Some((
            Scalar::Bool(*v.min_opt()?),
            Scalar::Bool(*v.max_opt()?),
            v.null_count_opt().map(|n| n as i64),
        )),
        Statistics::ByteArray(v) => Some((
            Scalar::Text(String::from_utf8(v.min_opt()?.data().to_vec()).ok()?),
            Scalar::Text(String::from_utf8(v.max_opt()?.data().to_vec()).ok()?),
            v.null_count_opt().map(|n| n as i64),
        )),
        _ => None,
    }
}
fn excluded(op: &str, v: &Scalar, min: &Scalar, max: &Scalar) -> Option<bool> {
    let lo = compare(min, v)?;
    let hi = compare(max, v)?;
    Some(match op {
        "eq" => lo.is_gt() || hi.is_lt(),
        "lt" => lo.is_ge(),
        "le" => lo.is_gt(),
        "gt" => hi.is_le(),
        "ge" => hi.is_lt(),
        _ => false,
    })
}
fn read_metadata<R: Read + Seek>(mut input: R, max: u64) -> Result<Vec<u8>, String> {
    let len = input.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if len > max {
        return Err(format!("file metadata bound exceeded: {len} > {max} bytes"));
    }
    input.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let cap = usize::try_from(len).map_err(|_| "file too large to buffer")?;
    let mut data = Vec::with_capacity(cap);
    input.read_to_end(&mut data).map_err(|e| e.to_string())?;
    Ok(data)
}

/// Analyze a Parquet file's row-group statistics without reading data pages.
pub fn plan_file(
    path: impl AsRef<Path>,
    predicate: &Predicate,
    max_metadata_bytes: u64,
    max_predicate_terms: usize,
) -> Result<Report, String> {
    let path = path.as_ref();
    let data = read_metadata(
        std::fs::File::open(path).map_err(|e| e.to_string())?,
        max_metadata_bytes,
    )?;
    let reader = SerializedFileReader::new(bytes::Bytes::from(data)).map_err(|e| e.to_string())?;
    let md = reader.metadata();
    if md.num_row_groups() > 100_000 {
        return Err("row-group limit exceeded".into());
    }
    let mut predicates = Vec::new();
    flatten(predicate, &mut predicates);
    if predicates.len() > max_predicate_terms {
        return Err("predicate term limit exceeded".into());
    }
    let mut groups = Vec::new();
    let (mut selected_bytes, mut total_bytes, mut selected_count) = (0i64, 0i64, 0);
    for (i, rg) in md.row_groups().iter().enumerate() {
        let (bytes, rows) = (rg.total_byte_size(), rg.num_rows());
        total_bytes = total_bytes.saturating_add(bytes);
        let (mut selected, mut evidence) = (true, Vec::new());
        for p in &predicates {
            let (column, decision, reason) = if let Some((column, value, op)) = values(p) {
                let index = md
                    .file_metadata()
                    .schema_descr()
                    .columns()
                    .iter()
                    .position(|c| c.name() == column);
                match index
                    .and_then(|j| rg.column(j).statistics())
                    .and_then(decode)
                {
                    None => (
                        column,
                        "unknown",
                        "missing or unsupported min/max statistics".to_string(),
                    ),
                    Some((min, max, _)) => match excluded(op, value, &min, &max) {
                        Some(true) => (
                            column,
                            "pruned",
                            format!("range [{min:?}, {max:?}] cannot satisfy {op}"),
                        ),
                        Some(false) => (
                            column,
                            "possible",
                            format!("range [{min:?}, {max:?}] overlaps {op}"),
                        ),
                        None => (
                            column,
                            "unknown",
                            "predicate and statistic types differ".into(),
                        ),
                    },
                }
            } else {
                let column = match p {
                    Predicate::IsNull { column } | Predicate::IsNotNull { column } => column,
                    _ => "",
                };
                let index = md
                    .file_metadata()
                    .schema_descr()
                    .columns()
                    .iter()
                    .position(|c| c.name() == column);
                let stats = index
                    .and_then(|j| rg.column(j).statistics())
                    .and_then(decode);
                match (p, stats) {
                    (Predicate::IsNull { .. }, Some((_, _, Some(0)))) => {
                        (column, "pruned", "null_count is zero".into())
                    }
                    (Predicate::IsNotNull { .. }, Some((_, _, Some(n)))) if n >= rows => {
                        (column, "pruned", "null_count equals row_count".into())
                    }
                    (_, Some((_, _, Some(_)))) => (
                        column,
                        "possible",
                        "null_count permits matching rows".into(),
                    ),
                    _ => (
                        column,
                        "unknown",
                        "null_count or row_count statistics unavailable".into(),
                    ),
                }
            };
            if decision == "pruned" {
                selected = false;
            }
            evidence.push(Evidence {
                column: column.into(),
                decision: decision.into(),
                reason,
            });
        }
        if selected {
            selected_count += 1;
            selected_bytes = selected_bytes.saturating_add(bytes);
        }
        groups.push(GroupReport {
            index: i,
            row_count: rows,
            scan_bytes: bytes,
            selected,
            evidence,
        });
    }
    Ok(Report {
        file: path.display().to_string(),
        total_row_groups: groups.len(),
        selected_row_groups: selected_count,
        total_scan_bytes: total_bytes,
        estimated_scan_bytes: selected_bytes,
        row_groups: groups,
    })
}
