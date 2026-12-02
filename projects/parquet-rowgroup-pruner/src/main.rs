mod predicate;

use parquet::{
    basic::LogicalType,
    file::{
        metadata::{ParquetMetaData, ParquetMetaDataReader},
        statistics::Statistics,
    },
};
use predicate::{CompareOp, Predicate, Scalar};
use serde::Serialize;
use std::{
    cmp::Ordering,
    env,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    process,
};

const DEFAULT_MAX_METADATA_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ROW_GROUPS: usize = 100_000;
const MAX_PREDICATE_TERMS: usize = 256;

#[derive(Debug, Serialize)]
struct Report {
    file: String,
    row_groups: Vec<GroupReport>,
}
#[derive(Debug, Serialize)]
struct GroupReport {
    index: usize,
    selected: bool,
    evidence: Vec<Evidence>,
}
#[derive(Debug, Serialize)]
struct Evidence {
    column: String,
    predicate: String,
    decision: String,
    reason: String,
}

fn term_count(predicate: &Predicate) -> usize {
    let mut pending = vec![predicate];
    let mut terms = 0;
    while let Some(current) = pending.pop() {
        match current {
            Predicate::And(a, b) | Predicate::Or(a, b) => {
                pending.push(a);
                pending.push(b);
            }
            _ => terms += 1,
        }
    }
    terms
}

fn format_predicate(p: &Predicate) -> String {
    match p {
        Predicate::Compare { column, op, value } => {
            let op = match op {
                CompareOp::Eq => "=",
                CompareOp::Ne => "!=",
                CompareOp::Lt => "<",
                CompareOp::Le => "<=",
                CompareOp::Gt => ">",
                CompareOp::Ge => ">=",
            };
            let value = match value {
                Scalar::Number(n) => n.to_string(),
                Scalar::Bool(b) => b.to_string(),
                Scalar::Text(s) => format!("'{}'", s.replace('\'', "\\'")),
            };
            format!("{column} {op} {value}")
        }
        Predicate::IsNull { column, negated } => {
            format!("{column} IS {}NULL", if *negated { "NOT " } else { "" })
        }
        Predicate::And(a, b) => format!("({} AND {})", format_predicate(a), format_predicate(b)),
        Predicate::Or(a, b) => format!("({} OR {})", format_predicate(a), format_predicate(b)),
    }
}

fn decode(
    stat: &Statistics,
    column: &parquet::schema::types::ColumnDescriptor,
) -> Option<(Scalar, Scalar)> {
    let logical_type = column.logical_type();
    match stat {
        Statistics::Int32(s)
            if logical_type.is_none()
                || matches!(logical_type, Some(LogicalType::Integer { .. })) =>
        {
            Some((
                Scalar::Number(f64::from(*s.min_opt()?)),
                Scalar::Number(f64::from(*s.max_opt()?)),
            ))
        }
        Statistics::Int64(s)
            if logical_type.is_none()
                || matches!(logical_type, Some(LogicalType::Integer { .. })) =>
        {
            let min = *s.min_opt()?;
            let max = *s.max_opt()?;
            // f64 cannot represent every i64. Unknown is safer than a rounded bound.
            if (min as f64) as i128 != i128::from(min) || (max as f64) as i128 != i128::from(max) {
                return None;
            }
            Some((Scalar::Number(min as f64), Scalar::Number(max as f64)))
        }
        Statistics::Float(s) if logical_type.is_none() => {
            let min = f64::from(*s.min_opt()?);
            let max = f64::from(*s.max_opt()?);
            if !min.is_finite() || !max.is_finite() {
                return None;
            }
            Some((Scalar::Number(min), Scalar::Number(max)))
        }
        Statistics::Double(s) if logical_type.is_none() => {
            let min = *s.min_opt()?;
            let max = *s.max_opt()?;
            if !min.is_finite() || !max.is_finite() {
                return None;
            }
            Some((Scalar::Number(min), Scalar::Number(max)))
        }
        Statistics::Boolean(s) if logical_type.is_none() => {
            Some((Scalar::Bool(*s.min_opt()?), Scalar::Bool(*s.max_opt()?)))
        }
        Statistics::ByteArray(s) if logical_type == Some(LogicalType::String) => Some((
            Scalar::Text(String::from_utf8(s.min_opt()?.data().to_vec()).ok()?),
            Scalar::Text(String::from_utf8(s.max_opt()?.data().to_vec()).ok()?),
        )),
        _ => None,
    }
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

/// Return true only when the complete min/max range proves no value can match.
fn excludes(op: CompareOp, value: &Scalar, min: &Scalar, max: &Scalar) -> Option<bool> {
    if compare(min, max)?.is_gt() {
        return None;
    }
    let low = compare(min, value)?;
    let high = compare(max, value)?;
    Some(match op {
        CompareOp::Eq => low.is_gt() || high.is_lt(),
        CompareOp::Ne => low == Ordering::Equal && high == Ordering::Equal,
        CompareOp::Lt => low.is_ge(),
        CompareOp::Le => low.is_gt(),
        CompareOp::Gt => high.is_le(),
        CompareOp::Ge => high.is_lt(),
    })
}

struct LeafResult {
    pruned: bool,
    evidence: Evidence,
}

fn evaluate_leaf(
    p: &Predicate,
    row_group: &parquet::file::metadata::RowGroupMetaData,
    schema: &parquet::schema::types::SchemaDescriptor,
) -> LeafResult {
    let (column, label) = match p {
        Predicate::Compare { column, .. } => (column.as_str(), format_predicate(p)),
        Predicate::IsNull { column, .. } => (column.as_str(), format_predicate(p)),
        _ => unreachable!("composite predicates are evaluated recursively"),
    };
    let columns = schema.columns();
    let path_index = columns.iter().position(|c| c.path().string() == column);
    let column_index = path_index.or_else(|| {
        let mut matches = columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.name() == column);
        let first = matches.next().map(|(i, _)| i)?;
        if matches.next().is_none() {
            Some(first)
        } else {
            None
        }
    });
    let Some(index) = column_index else {
        let reason = if columns.iter().any(|c| c.name() == column) {
            "column name is ambiguous; use its full path"
        } else {
            "column is absent from the file schema"
        };
        return unknown(column, label, reason);
    };
    let Some(chunk) = row_group.columns().get(index) else {
        return unknown(column, label, "column metadata is incomplete");
    };
    match p {
        Predicate::Compare { op, value, .. } => {
            let Some(stats) = chunk.statistics() else {
                return unknown(column, label, "statistics are absent");
            };
            let Some((min, max)) = decode(stats, &columns[index]) else {
                return unknown(column, label, "statistics are malformed or unsupported");
            };
            match excludes(*op, value, &min, &max) {
                Some(true) => LeafResult {
                    pruned: true,
                    evidence: Evidence {
                        column: column.to_string(),
                        predicate: label,
                        decision: "pruned".into(),
                        reason: format!(
                            "statistics range [{min:?}, {max:?}] cannot satisfy comparison"
                        ),
                    },
                },
                Some(false) => LeafResult {
                    pruned: false,
                    evidence: Evidence {
                        column: column.to_string(),
                        predicate: label,
                        decision: "possible".into(),
                        reason: format!("statistics range [{min:?}, {max:?}] overlaps comparison"),
                    },
                },
                None => unknown(
                    column,
                    label,
                    "predicate and statistics types are incomparable",
                ),
            }
        }
        Predicate::IsNull { negated, .. } => {
            let Some(stats) = chunk.statistics() else {
                return unknown(column, label, "null-count statistics are absent");
            };
            let nulls = stats.null_count_opt();
            let Some(nulls) = nulls else {
                return unknown(column, label, "null count is absent");
            };
            if columns[index].max_rep_level() != 0 {
                return unknown(
                    column,
                    label,
                    "repeated columns have no row-level null-count bound",
                );
            }
            let rows = match u64::try_from(row_group.num_rows()) {
                Ok(rows) => rows,
                Err(_) => return unknown(column, label, "row count is invalid"),
            };
            if nulls > rows {
                return unknown(column, label, "null count is outside row-group bounds");
            }
            let pruned = if *negated { nulls == rows } else { nulls == 0 };
            LeafResult {
                pruned,
                evidence: Evidence {
                    column: column.to_string(),
                    predicate: label,
                    decision: if pruned { "pruned" } else { "possible" }.into(),
                    reason: if pruned {
                        format!("null count {nulls} of {rows} proves predicate cannot match")
                    } else {
                        format!("null count {nulls} of {rows} leaves matching rows possible")
                    },
                },
            }
        }
        _ => unreachable!(),
    }
}

fn unknown(column: &str, predicate: String, reason: &str) -> LeafResult {
    LeafResult {
        pruned: false,
        evidence: Evidence {
            column: column.to_string(),
            predicate,
            decision: "unknown".into(),
            reason: reason.into(),
        },
    }
}

fn evaluate(
    p: &Predicate,
    row_group: &parquet::file::metadata::RowGroupMetaData,
    schema: &parquet::schema::types::SchemaDescriptor,
    evidence: &mut Vec<Evidence>,
) -> bool {
    match p {
        Predicate::And(left, right) => {
            // A conjunction is impossible if either side is impossible.
            let a = evaluate(left, row_group, schema, evidence);
            let b = evaluate(right, row_group, schema, evidence);
            a || b
        }
        Predicate::Or(left, right) => {
            // A disjunction is impossible only when both sides are impossible.
            let a = evaluate(left, row_group, schema, evidence);
            let b = evaluate(right, row_group, schema, evidence);
            a && b
        }
        _ => {
            let result = evaluate_leaf(p, row_group, schema);
            let pruned = result.pruned;
            evidence.push(result.evidence);
            pruned
        }
    }
}

fn validate_footer_bound<R: Read + Seek>(
    mut input: R,
    max_metadata_bytes: u64,
) -> Result<u64, String> {
    let file_len = input.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if file_len < 12 {
        return Err("file is too small to be Parquet".into());
    }
    input.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut header = [0; 4];
    input.read_exact(&mut header).map_err(|e| e.to_string())?;
    if &header != b"PAR1" {
        return Err("invalid Parquet header".into());
    }
    input.seek(SeekFrom::End(-8)).map_err(|e| e.to_string())?;
    let mut footer = [0; 8];
    input.read_exact(&mut footer).map_err(|e| e.to_string())?;
    if &footer[4..] != b"PAR1" {
        return Err("invalid Parquet footer".into());
    }
    let metadata_len = u64::from(u32::from_le_bytes(
        footer[..4].try_into().expect("four bytes"),
    ));
    if metadata_len > max_metadata_bytes {
        return Err(format!(
            "metadata bound exceeded: {metadata_len} > {max_metadata_bytes} bytes"
        ));
    }
    if metadata_len
        .checked_add(8)
        .is_none_or(|tail_len| tail_len > file_len - 4)
    {
        return Err("footer metadata length exceeds file bounds".into());
    }
    Ok(metadata_len)
}

fn parse_bounded_metadata(
    mut file: File,
    max_metadata_bytes: u64,
) -> Result<ParquetMetaData, String> {
    validate_footer_bound(&mut file, max_metadata_bytes)?;
    ParquetMetaDataReader::new()
        .parse_and_finish(&file)
        .map_err(|e| e.to_string())
}

fn run(path: PathBuf, max_bytes: u64, predicate: &Predicate) -> Result<Report, String> {
    let file = File::open(&path).map_err(|e| e.to_string())?;
    let metadata = parse_bounded_metadata(file, max_bytes)?;
    if metadata.num_row_groups() > MAX_ROW_GROUPS {
        return Err("row-group limit exceeded".into());
    }
    let schema = metadata.file_metadata().schema_descr();
    let mut groups = Vec::with_capacity(metadata.num_row_groups());
    for (index, row_group) in metadata.row_groups().iter().enumerate() {
        let mut evidence = Vec::new();
        let pruned = evaluate(predicate, row_group, schema, &mut evidence);
        groups.push(GroupReport {
            index,
            selected: !pruned,
            evidence,
        });
    }
    Ok(Report {
        file: path.display().to_string(),
        row_groups: groups,
    })
}

fn usage() -> ! {
    eprintln!("usage: parquet-rowgroup-pruner FILE --predicate EXPR [--max-metadata-bytes N]");
    process::exit(2)
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next().map(PathBuf::from) else {
        usage();
    };
    let mut max_bytes = DEFAULT_MAX_METADATA_BYTES;
    let mut expression = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--predicate" => expression = args.next(),
            "--max-metadata-bytes" => {
                max_bytes = args.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            _ => {
                eprintln!("unknown argument: {arg}");
                process::exit(2);
            }
        }
    }
    let Some(expression) = expression else {
        usage();
    };
    let predicate = match predicate::parse(&expression) {
        Ok(p) if term_count(&p) <= MAX_PREDICATE_TERMS => p,
        Ok(_) => {
            eprintln!("predicate term limit exceeded");
            process::exit(2);
        }
        Err(error) => {
            eprintln!("invalid predicate: {error}");
            process::exit(2);
        }
    };
    match run(path, max_bytes, &predicate) {
        Ok(report) => println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("report serializes")
        ),
        Err(error) => {
            eprintln!("{error}");
            process::exit(1);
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
            reader::FileReader,
            writer::SerializedFileWriter,
        },
        schema::parser::parse_message_type,
    };
    use std::{io::Cursor, sync::Arc};

    fn fixture(stats: EnabledStatistics) -> Vec<u8> {
        let schema =
            Arc::new(parse_message_type("message schema { optional int32 age; }").unwrap());
        let props = Arc::new(
            WriterProperties::builder()
                .set_statistics_enabled(stats)
                .build(),
        );
        let mut output = Cursor::new(Vec::new());
        let mut writer = SerializedFileWriter::new(&mut output, schema, props).unwrap();
        for values in [&[10, 20][..], &[40, 50][..]] {
            let mut group = writer.next_row_group().unwrap();
            let mut column = group.next_column().unwrap().unwrap();
            column
                .typed::<Int32Type>()
                .write_batch(values, Some(&vec![1; values.len()]), None)
                .unwrap();
            column.close().unwrap();
            group.close().unwrap();
        }
        writer.close().unwrap();
        output.into_inner()
    }

    fn null_fixture() -> Vec<u8> {
        let schema =
            Arc::new(parse_message_type("message schema { optional int32 age; }").unwrap());
        let props = Arc::new(
            WriterProperties::builder()
                .set_statistics_enabled(EnabledStatistics::Chunk)
                .build(),
        );
        let mut output = Cursor::new(Vec::new());
        let mut writer = SerializedFileWriter::new(&mut output, schema, props).unwrap();
        for (values, definitions) in [
            (&[10][..], &[0, 1][..]),
            (&[][..], &[0, 0][..]),
            (&[30, 31][..], &[1, 1][..]),
        ] {
            let mut group = writer.next_row_group().unwrap();
            let mut column = group.next_column().unwrap().unwrap();
            column
                .typed::<Int32Type>()
                .write_batch(values, Some(definitions), None)
                .unwrap();
            column.close().unwrap();
            group.close().unwrap();
        }
        writer.close().unwrap();
        output.into_inner()
    }

    fn plan(bytes: Vec<u8>, expression: &str) -> Report {
        let reader =
            parquet::file::reader::SerializedFileReader::new(bytes::Bytes::from(bytes)).unwrap();
        let metadata = reader.metadata();
        let predicate = predicate::parse(expression).unwrap();
        let mut row_groups = Vec::new();
        for (index, rg) in metadata.row_groups().iter().enumerate() {
            let mut evidence = Vec::new();
            let pruned = evaluate(
                &predicate,
                rg,
                metadata.file_metadata().schema_descr(),
                &mut evidence,
            );
            row_groups.push(GroupReport {
                index,
                selected: !pruned,
                evidence,
            });
        }
        Report {
            file: "fixture.parquet".into(),
            row_groups,
        }
    }

    #[test]
    fn generated_fixture_prunes_by_bounds_and_obeys_boolean_logic() {
        let report = plan(fixture(EnabledStatistics::Chunk), "age >= 35 AND age < 60");
        assert!(!report.row_groups[0].selected);
        assert!(report.row_groups[1].selected);
        let or = plan(fixture(EnabledStatistics::Chunk), "age < 0 OR age > 100");
        assert!(or.row_groups.iter().all(|g| !g.selected));
    }

    #[test]
    fn null_count_pruning_respects_mixed_and_all_null_groups() {
        let is_null = plan(null_fixture(), "age IS NULL");
        assert!(is_null.row_groups[0].selected);
        assert!(is_null.row_groups[1].selected);
        assert!(!is_null.row_groups[2].selected);
        let is_not_null = plan(null_fixture(), "age IS NOT NULL");
        assert!(is_not_null.row_groups[0].selected);
        assert!(!is_not_null.row_groups[1].selected);
        assert!(is_not_null.row_groups[2].selected);
    }

    #[test]
    fn missing_stats_and_incomparable_values_never_prune() {
        let missing = plan(fixture(EnabledStatistics::None), "age > 100");
        assert!(missing
            .row_groups
            .iter()
            .all(|g| g.selected && g.evidence.iter().any(|e| e.decision == "unknown")));
        let incomparable = plan(fixture(EnabledStatistics::Chunk), "age = 'not a number'");
        assert!(incomparable.row_groups.iter().all(|g| g.selected));
    }

    #[test]
    fn bounded_file_and_cli_json_are_deterministic() {
        let bytes = fixture(EnabledStatistics::Chunk);
        assert!(validate_footer_bound(Cursor::new(bytes.clone()), 0).is_err());
        assert!(validate_footer_bound(Cursor::new(bytes.clone()), bytes.len() as u64).is_ok());
        let a = serde_json::to_string_pretty(&plan(bytes.clone(), "age > 15")).unwrap();
        let b = serde_json::to_string_pretty(&plan(bytes, "age > 15")).unwrap();
        assert_eq!(a, b);
    }
}
