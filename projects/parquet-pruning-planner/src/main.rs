use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    env,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    process,
};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Predicate {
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
enum Scalar {
    Number(f64),
    Text(String),
    Bool(bool),
}
#[derive(Serialize)]
struct Report {
    file: String,
    total_row_groups: usize,
    selected_row_groups: usize,
    total_scan_bytes: i64,
    estimated_scan_bytes: i64,
    row_groups: Vec<GroupReport>,
}
#[derive(Serialize)]
struct GroupReport {
    index: usize,
    row_count: i64,
    scan_bytes: i64,
    selected: bool,
    evidence: Vec<Evidence>,
}
#[derive(Serialize)]
struct Evidence {
    column: String,
    decision: String,
    reason: String,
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
fn run(
    path: PathBuf,
    max_bytes: u64,
    max_terms: usize,
    predicate: Predicate,
) -> Result<Report, String> {
    let file = File::open(&path).map_err(|e| e.to_string())?;
    let data = read_metadata(file, max_bytes)?;
    let reader = SerializedFileReader::new(bytes::Bytes::from(data)).map_err(|e| e.to_string())?;
    let md = reader.metadata();
    if md.num_row_groups() > 100_000 {
        return Err("row-group limit exceeded".into());
    }
    let mut predicates = Vec::new();
    flatten(&predicate, &mut predicates);
    if predicates.len() > max_terms {
        return Err("predicate term limit exceeded".into());
    }
    let mut groups = Vec::new();
    let mut selected_bytes = 0i64;
    let mut total_bytes = 0i64;
    let mut selected_count = 0;
    for (i, rg) in md.row_groups().iter().enumerate() {
        let bytes = rg.total_byte_size();
        let rows = rg.num_rows();
        total_bytes = total_bytes.saturating_add(bytes);
        let mut selected = true;
        let mut evidence = Vec::new();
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
                selected = false
            }
            evidence.push(Evidence {
                column: column.into(),
                decision: decision.into(),
                reason,
            });
        }
        if selected {
            selected_count += 1;
            selected_bytes = selected_bytes.saturating_add(bytes)
        }
        groups.push(GroupReport {
            index: i,
            row_count: rows,
            scan_bytes: bytes,
            selected,
            evidence,
        })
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
fn main() {
    let mut args = env::args().skip(1);
    let path = args.next().map(PathBuf::from);
    let (mut max_bytes, mut max_terms, mut pred) = (64 * 1024 * 1024u64, 64usize, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--predicate" => pred = args.next().and_then(|v| serde_json::from_str(&v).ok()),
            "--max-metadata-bytes" => {
                max_bytes = args.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            "--max-predicate-terms" => {
                max_terms = args.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            _ => {
                eprintln!("unknown argument: {arg}");
                process::exit(2)
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: parquet-pruning-planner FILE --predicate JSON");
        process::exit(2)
    };
    let Some(predicate) = pred else {
        eprintln!("--predicate must contain valid predicate JSON");
        process::exit(2)
    };
    match run(path, max_bytes, max_terms, predicate) {
        Ok(report) => println!("{}", serde_json::to_string_pretty(&report).unwrap()),
        Err(e) => {
            eprintln!("{e}");
            process::exit(1)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparisons_are_conservative_and_typed() {
        let low = Scalar::Number(3.0);
        let high = Scalar::Number(7.0);
        assert_eq!(
            excluded("eq", &Scalar::Number(9.0), &low, &high),
            Some(true)
        );
        assert_eq!(excluded("lt", &Scalar::Text("x".into()), &low, &high), None);
        assert_eq!(
            excluded("ge", &Scalar::Number(5.0), &low, &high),
            Some(false)
        );
    }
}
