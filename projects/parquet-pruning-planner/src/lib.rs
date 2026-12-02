use parquet::file::{
    reader::{FileReader, SerializedFileReader},
    statistics::Statistics,
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Eq {
        column: String,
        value: Scalar,
    },
    Lt {
        column: String,
        value: Scalar,
    },
    Le {
        column: String,
        value: Scalar,
    },
    Gt {
        column: String,
        value: Scalar,
    },
    Ge {
        column: String,
        value: Scalar,
    },
    Between {
        column: String,
        lower: Scalar,
        upper: Scalar,
    },
    IsNull {
        column: String,
    },
    IsNotNull {
        column: String,
    },
    And {
        predicates: Vec<Predicate>,
    },
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    Number(f64),
    Text(String),
    Bool(bool),
}
#[derive(Debug, Clone, Deserialize)]
pub struct Metadata {
    pub file: String,
    pub row_groups: Vec<MetadataGroup>,
    #[serde(default)]
    pub partitions: BTreeMap<String, Scalar>,
}
#[derive(Debug, Clone, Deserialize)]
pub struct MetadataGroup {
    pub row_count: i64,
    pub scan_bytes: i64,
    #[serde(default)]
    pub columns: BTreeMap<String, ColumnStatistics>,
}
#[derive(Debug, Clone, Deserialize)]
pub struct ColumnStatistics {
    pub min: Option<Scalar>,
    pub max: Option<Scalar>,
    pub null_count: Option<i64>,
    #[serde(default)]
    pub truncated: bool,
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

fn compare(a: &Scalar, b: &Scalar) -> Option<Ordering> {
    match (a, b) {
        (Scalar::Number(x), Scalar::Number(y)) if x.is_finite() && y.is_finite() => {
            x.partial_cmp(y)
        }
        (Scalar::Text(x), Scalar::Text(y)) => Some(x.cmp(y)),
        (Scalar::Bool(x), Scalar::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}
fn leaves<'a>(p: &'a Predicate, out: &mut Vec<&'a Predicate>) {
    match p {
        Predicate::And { predicates } => {
            for p in predicates {
                leaves(p, out)
            }
        }
        _ => out.push(p),
    }
}
fn column(p: &Predicate) -> &str {
    match p {
        Predicate::Eq { column, .. }
        | Predicate::Lt { column, .. }
        | Predicate::Le { column, .. }
        | Predicate::Gt { column, .. }
        | Predicate::Ge { column, .. }
        | Predicate::Between { column, .. }
        | Predicate::IsNull { column }
        | Predicate::IsNotNull { column } => column,
        Predicate::And { .. } => "",
    }
}
fn range_excludes(p: &Predicate, min: &Scalar, max: &Scalar) -> Option<bool> {
    let (lo, hi) = (min, max);
    match p {
        Predicate::Eq { value, .. } => {
            Some(compare(hi, value)?.is_lt() || compare(lo, value)?.is_gt())
        }
        Predicate::Lt { value, .. } => Some(compare(lo, value)?.is_ge()),
        Predicate::Le { value, .. } => Some(compare(lo, value)?.is_gt()),
        Predicate::Gt { value, .. } => Some(compare(hi, value)?.is_le()),
        Predicate::Ge { value, .. } => Some(compare(hi, value)?.is_lt()),
        Predicate::Between { lower, upper, .. } => {
            Some(compare(hi, lower)?.is_lt() || compare(lo, upper)?.is_gt())
        }
        _ => None,
    }
}
fn evidence(
    p: &Predicate,
    group: &MetadataGroup,
    partitions: &BTreeMap<String, Scalar>,
) -> Evidence {
    let col = column(p);
    if let Some(value) = partitions.get(col) {
        let pass = match p {
            Predicate::IsNull { .. } => {
                return Evidence {
                    column: col.into(),
                    decision: "unknown".into(),
                    reason: "partition value cannot establish nullness".into(),
                }
            }
            Predicate::IsNotNull { .. } => Some(true),
            Predicate::Between { lower, upper, .. } => compare(value, lower)
                .zip(compare(value, upper))
                .map(|(l, h)| !l.is_lt() && !h.is_gt()),
            _ => {
                let (op, v) = match p {
                    Predicate::Eq { value, .. } => ("eq", value),
                    Predicate::Lt { value, .. } => ("lt", value),
                    Predicate::Le { value, .. } => ("le", value),
                    Predicate::Gt { value, .. } => ("gt", value),
                    Predicate::Ge { value, .. } => ("ge", value),
                    _ => ("", value),
                };
                compare(value, v).map(|o| match op {
                    "eq" => o.is_eq(),
                    "lt" => o.is_lt(),
                    "le" => !o.is_gt(),
                    "gt" => o.is_gt(),
                    "ge" => !o.is_lt(),
                    _ => true,
                })
            }
        };
        return match pass {
            Some(false) => Evidence {
                column: col.into(),
                decision: "pruned".into(),
                reason: format!("partition value {value:?} cannot satisfy predicate"),
            },
            Some(true) => Evidence {
                column: col.into(),
                decision: "possible".into(),
                reason: format!("partition value {value:?} satisfies predicate"),
            },
            None => Evidence {
                column: col.into(),
                decision: "unknown".into(),
                reason: "partition value type is incompatible".into(),
            },
        };
    }
    let Some(stats) = group.columns.get(col) else {
        return Evidence {
            column: col.into(),
            decision: "unknown".into(),
            reason: "column statistics are missing".into(),
        };
    };
    if let Predicate::IsNull { .. } = p {
        return match stats.null_count {
            Some(0) => Evidence {
                column: col.into(),
                decision: "pruned".into(),
                reason: "null_count is zero".into(),
            },
            Some(n) if n > 0 => Evidence {
                column: col.into(),
                decision: "possible".into(),
                reason: "null_count permits matching rows".into(),
            },
            _ => Evidence {
                column: col.into(),
                decision: "unknown".into(),
                reason: "null_count is unavailable".into(),
            },
        };
    }
    if let Predicate::IsNotNull { .. } = p {
        return match stats.null_count {
            Some(n) if n >= group.row_count => Evidence {
                column: col.into(),
                decision: "pruned".into(),
                reason: "all rows are null".into(),
            },
            Some(n) if n >= 0 => Evidence {
                column: col.into(),
                decision: "possible".into(),
                reason: "null_count permits matching rows".into(),
            },
            _ => Evidence {
                column: col.into(),
                decision: "unknown".into(),
                reason: "null_count is unavailable".into(),
            },
        };
    }
    if stats.truncated {
        return Evidence {
            column: col.into(),
            decision: "unknown".into(),
            reason: "statistics are marked truncated".into(),
        };
    }
    match (&stats.min, &stats.max) {
        (Some(min), Some(max)) => match range_excludes(p, min, max) {
            Some(true) => Evidence {
                column: col.into(),
                decision: "pruned".into(),
                reason: format!("statistics [{min:?}, {max:?}] exclude predicate"),
            },
            Some(false) => Evidence {
                column: col.into(),
                decision: "possible".into(),
                reason: format!("statistics [{min:?}, {max:?}] overlap predicate"),
            },
            None => Evidence {
                column: col.into(),
                decision: "unknown".into(),
                reason: "predicate and statistics types differ or bounds are invalid".into(),
            },
        },
        _ => Evidence {
            column: col.into(),
            decision: "unknown".into(),
            reason: "min/max statistics are unavailable".into(),
        },
    }
}
fn report(
    file: String,
    groups: &[MetadataGroup],
    partitions: &BTreeMap<String, Scalar>,
    predicate: &Predicate,
    max_terms: usize,
) -> Result<Report, String> {
    let mut terms = Vec::new();
    leaves(predicate, &mut terms);
    if terms.len() > max_terms {
        return Err("predicate term limit exceeded".into());
    }
    let mut output = Vec::new();
    let (mut total, mut selected_bytes, mut count) = (0i64, 0i64, 0usize);
    for (index, g) in groups.iter().enumerate() {
        let evidence: Vec<_> = terms.iter().map(|p| evidence(p, g, partitions)).collect();
        let selected = !evidence.iter().any(|e| e.decision == "pruned");
        total = total.saturating_add(g.scan_bytes.max(0));
        if selected {
            count += 1;
            selected_bytes = selected_bytes.saturating_add(g.scan_bytes.max(0));
        }
        output.push(GroupReport {
            index,
            row_count: g.row_count,
            scan_bytes: g.scan_bytes,
            selected,
            evidence,
        });
    }
    Ok(Report {
        file,
        total_row_groups: groups.len(),
        selected_row_groups: count,
        total_scan_bytes: total,
        estimated_scan_bytes: selected_bytes,
        row_groups: output,
    })
}
pub fn plan_metadata(
    metadata: &Metadata,
    predicate: &Predicate,
    max_predicate_terms: usize,
) -> Result<Report, String> {
    if metadata.row_groups.len() > 100_000 {
        return Err("row-group limit exceeded".into());
    }
    report(
        metadata.file.clone(),
        &metadata.row_groups,
        &metadata.partitions,
        predicate,
        max_predicate_terms,
    )
}
fn decode(s: &Statistics) -> Option<ColumnStatistics> {
    let (min, max, null_count) = match s {
        Statistics::Int32(v) => (
            Some(Scalar::Number(*v.min_opt()? as f64)),
            Some(Scalar::Number(*v.max_opt()? as f64)),
            v.null_count_opt().map(|n| n as i64),
        ),
        Statistics::Int64(v) => (
            Some(Scalar::Number(*v.min_opt()? as f64)),
            Some(Scalar::Number(*v.max_opt()? as f64)),
            v.null_count_opt().map(|n| n as i64),
        ),
        Statistics::Float(v) => (
            Some(Scalar::Number(*v.min_opt()? as f64)),
            Some(Scalar::Number(*v.max_opt()? as f64)),
            v.null_count_opt().map(|n| n as i64),
        ),
        Statistics::Double(v) => (
            Some(Scalar::Number(*v.min_opt()?)),
            Some(Scalar::Number(*v.max_opt()?)),
            v.null_count_opt().map(|n| n as i64),
        ),
        Statistics::Boolean(v) => (
            Some(Scalar::Bool(*v.min_opt()?)),
            Some(Scalar::Bool(*v.max_opt()?)),
            v.null_count_opt().map(|n| n as i64),
        ),
        Statistics::ByteArray(v) => (
            Some(Scalar::Text(
                String::from_utf8(v.min_opt()?.data().to_vec()).ok()?,
            )),
            Some(Scalar::Text(
                String::from_utf8(v.max_opt()?.data().to_vec()).ok()?,
            )),
            v.null_count_opt().map(|n| n as i64),
        ),
        _ => return None,
    };
    Some(ColumnStatistics {
        min,
        max,
        null_count,
        truncated: false,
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
    let names = md.file_metadata().schema_descr().columns();
    let mut groups = Vec::new();
    for rg in md.row_groups() {
        let mut columns = BTreeMap::new();
        for (i, c) in names.iter().enumerate() {
            if let Some(s) = rg.column(i).statistics().and_then(decode) {
                columns.insert(c.name().to_string(), s);
            }
        }
        groups.push(MetadataGroup {
            row_count: rg.num_rows(),
            scan_bytes: rg.total_byte_size(),
            columns,
        });
    }
    report(
        path.display().to_string(),
        &groups,
        &BTreeMap::new(),
        predicate,
        max_predicate_terms,
    )
}
