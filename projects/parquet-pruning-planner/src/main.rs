use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use serde::{Deserialize, Serialize};
use std::{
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
    row_groups: Vec<GroupReport>,
}
#[derive(Serialize)]
struct GroupReport {
    index: usize,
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
fn fields(p: &Predicate) -> (&str, &Scalar, &str) {
    match p {
        Predicate::Eq { column, value } => (column, value, "eq"),
        Predicate::Lt { column, value } => (column, value, "lt"),
        Predicate::Le { column, value } => (column, value, "le"),
        Predicate::Gt { column, value } => (column, value, "gt"),
        Predicate::Ge { column, value } => (column, value, "ge"),
        Predicate::And { .. } => unreachable!(),
    }
}
fn decode(stat: &Statistics) -> Option<(Scalar, Scalar)> {
    match stat {
        Statistics::Int32(s) => Some((
            Scalar::Number(*s.min_opt()? as f64),
            Scalar::Number(*s.max_opt()? as f64),
        )),
        Statistics::Int64(s) => Some((
            Scalar::Number(*s.min_opt()? as f64),
            Scalar::Number(*s.max_opt()? as f64),
        )),
        Statistics::Float(s) => Some((
            Scalar::Number(*s.min_opt()? as f64),
            Scalar::Number(*s.max_opt()? as f64),
        )),
        Statistics::Double(s) => {
            Some((Scalar::Number(*s.min_opt()?), Scalar::Number(*s.max_opt()?)))
        }
        Statistics::Boolean(s) => Some((Scalar::Bool(*s.min_opt()?), Scalar::Bool(*s.max_opt()?))),
        Statistics::ByteArray(s) => Some((
            Scalar::Text(String::from_utf8(s.min_opt()?.data().to_vec()).ok()?),
            Scalar::Text(String::from_utf8(s.max_opt()?.data().to_vec()).ok()?),
        )),
        _ => None,
    }
}
fn compare(a: &Scalar, b: &Scalar) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Scalar::Number(x), Scalar::Number(y)) => x.partial_cmp(y),
        (Scalar::Text(x), Scalar::Text(y)) => Some(x.cmp(y)),
        (Scalar::Bool(x), Scalar::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}
fn exclude(op: &str, value: &Scalar, min: &Scalar, max: &Scalar) -> Option<bool> {
    let lo = compare(min, value)?;
    let hi = compare(max, value)?;
    Some(match op {
        "eq" => lo.is_gt() || hi.is_lt(),
        "lt" => lo.is_ge(),
        "le" => lo.is_gt(),
        "gt" => hi.is_le(),
        "ge" => hi.is_lt(),
        _ => false,
    })
}
fn read_metadata<R: Read + Seek>(mut input: R, max_bytes: u64) -> Result<Vec<u8>, String> {
    let len = input.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if len > max_bytes {
        return Err(format!(
            "file metadata bound exceeded: {len} > {max_bytes} bytes"
        ));
    }
    input.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let capacity = usize::try_from(len).map_err(|_| "file too large to buffer".to_string())?;
    let mut bytes = Vec::with_capacity(capacity);
    input.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}
fn run(
    path: PathBuf,
    max_bytes: u64,
    max_depth: usize,
    predicate: Predicate,
) -> Result<Report, String> {
    let file = File::open(&path).map_err(|e| e.to_string())?;
    let metadata = read_metadata(file, max_bytes)?;
    let reader =
        SerializedFileReader::new(bytes::Bytes::from(metadata)).map_err(|e| e.to_string())?;
    let md = reader.metadata();
    if md.num_row_groups() > 100_000 {
        return Err("row-group limit exceeded".into());
    }
    let mut predicates = Vec::new();
    flatten(&predicate, &mut predicates);
    if predicates.len() > max_depth {
        return Err("predicate nesting/term limit exceeded".into());
    }
    let mut groups = Vec::new();
    for (i, rg) in md.row_groups().iter().enumerate() {
        let mut evidence = Vec::new();
        let mut selected = true;
        for p in &predicates {
            let (column, value, op) = fields(p);
            let index = md
                .file_metadata()
                .schema_descr()
                .columns()
                .iter()
                .position(|c| c.name() == column);
            let result = index
                .and_then(|j| rg.column(j).statistics())
                .and_then(decode);
            let (decision, reason) = match result {
                None => (
                    "unknown".to_string(),
                    "missing, malformed, or unsupported statistics".to_string(),
                ),
                Some((min, max)) => match exclude(op, value, &min, &max) {
                    Some(true) => (
                        "pruned".into(),
                        format!(
                            "statistics range [{:?}, {:?}] cannot satisfy {}",
                            min, max, op
                        ),
                    ),
                    Some(false) => (
                        "possible".into(),
                        format!("statistics range [{:?}, {:?}] overlaps predicate", min, max),
                    ),
                    None => (
                        "unknown".into(),
                        "predicate and statistics types are incompatible".into(),
                    ),
                },
            };
            if decision == "pruned" {
                selected = false;
            }
            evidence.push(Evidence {
                column: column.into(),
                decision,
                reason,
            });
        }
        groups.push(GroupReport {
            index: i,
            selected,
            evidence,
        });
    }
    Ok(Report {
        file: path.display().to_string(),
        row_groups: groups,
    })
}
fn main() {
    let mut args = env::args().skip(1);
    let path = args.next().map(PathBuf::from);
    let mut max_bytes = 64 * 1024 * 1024u64;
    let mut max_depth = 64usize;
    let mut pred = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--predicate" => pred = args.next().and_then(|v| serde_json::from_str(&v).ok()),
            "--max-metadata-bytes" => {
                max_bytes = args.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            "--max-predicate-terms" => {
                max_depth = args.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            _ => {
                eprintln!("unknown argument: {arg}");
                process::exit(2)
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: parquet-pruning-planner FILE --predicate JSON [--max-metadata-bytes N] [--max-predicate-terms N]");
        process::exit(2)
    };
    let Some(predicate) = pred else {
        eprintln!("--predicate must contain valid predicate JSON");
        process::exit(2)
    };
    match run(path, max_bytes, max_depth, predicate) {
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
    use parquet::{
        data_type::Int32Type,
        file::{
            properties::{EnabledStatistics, WriterProperties},
            writer::SerializedFileWriter,
        },
        schema::parser::parse_message_type,
    };
    use std::{io::Cursor, sync::Arc};

    fn fixture(stats: EnabledStatistics) -> Vec<u8> {
        let schema =
            Arc::new(parse_message_type("message schema { optional int32 age; }").unwrap());
        let mut output = Cursor::new(Vec::new());
        let props = Arc::new(
            WriterProperties::builder()
                .set_statistics_enabled(stats)
                .build(),
        );
        let mut writer = SerializedFileWriter::new(&mut output, schema, props).unwrap();
        let mut group = writer.next_row_group().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<Int32Type>()
            .write_batch(&[10, 20, 30], Some(&[1, 1, 1]), None)
            .unwrap();
        column.close().unwrap();
        group.close().unwrap();
        writer.close().unwrap();
        output.into_inner()
    }

    #[test]
    fn bounded_fixture_evaluates_predicate_and_retains_unknown_stats() {
        let known = fixture(EnabledStatistics::Chunk);
        let path =
            std::env::temp_dir().join(format!("parquet-pruner-{}.parquet", std::process::id()));
        std::fs::write(&path, &known).unwrap();
        let pred = Predicate::Gt {
            column: "age".into(),
            value: Scalar::Number(40.0),
        };
        let report = run(path.clone(), known.len() as u64, 64, pred.clone()).unwrap();
        assert!(!report.row_groups[0].selected);
        assert_eq!(report.row_groups[0].evidence[0].decision, "pruned");
        assert!(run(path.clone(), known.len() as u64 - 1, 64, pred).is_err());

        let unknown = fixture(EnabledStatistics::None);
        std::fs::write(&path, unknown).unwrap();
        let report = run(
            path.clone(),
            1024 * 1024,
            64,
            Predicate::Gt {
                column: "age".into(),
                value: Scalar::Number(40.0),
            },
        )
        .unwrap();
        assert!(report.row_groups[0].selected);
        assert_eq!(report.row_groups[0].evidence[0].decision, "unknown");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn incompatible_predicate_types_remain_possible() {
        assert_eq!(
            exclude(
                "eq",
                &Scalar::Text("x".into()),
                &Scalar::Number(1.0),
                &Scalar::Number(3.0)
            ),
            None
        );
    }
}
