use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Integer(i64),
    Float(f64),
    Text(String),
    Boolean(bool),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Predicate {
    pub column: String,
    pub op: CompareOp,
    pub value: Scalar,
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_files: usize,
    pub max_row_groups: usize,
    pub max_columns: usize,
}

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("cannot inventory {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("file limit exceeded: found more than {limit} Parquet files")]
    FileLimit { limit: usize },
    #[error("row-group limit exceeded for {path}: {count} > {limit}")]
    RowGroupLimit {
        path: String,
        count: usize,
        limit: usize,
    },
    #[error("column limit exceeded for {path}: {count} > {limit}")]
    ColumnLimit {
        path: String,
        count: usize,
        limit: usize,
    },
    #[error("failed to read Parquet metadata from {path}: {message}")]
    Parquet { path: String, message: String },
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub files: Vec<FileReport>,
    pub totals: Totals,
}
#[derive(Debug, Serialize)]
pub struct FileReport {
    pub path: String,
    pub rows: i64,
    pub row_groups: Vec<RowGroupReport>,
    pub compressed_bytes: i64,
    pub skew_ratio: Option<f64>,
    pub predicate: Option<PredicateReport>,
    pub diagnostics: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct RowGroupReport {
    pub rows: i64,
    pub compressed_bytes: i64,
    pub columns: Vec<ColumnReport>,
    pub predicate_may_match: Option<bool>,
}
#[derive(Debug, Serialize)]
pub struct ColumnReport {
    pub name: String,
    pub physical_type: String,
    pub min: Option<Scalar>,
    pub max: Option<Scalar>,
    pub null_count: Option<i64>,
    pub diagnostic: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct PredicateReport {
    pub column: String,
    pub row_groups_pruned: usize,
    pub row_groups_total: usize,
    pub estimated_rows_pruned: i64,
    pub estimated_scan_reduction: f64,
    pub diagnostics: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct Totals {
    pub files: usize,
    pub rows: i64,
    pub compressed_bytes: i64,
    pub row_groups: usize,
    pub estimated_scan_reduction: Option<f64>,
}

pub fn profile(
    input: &Path,
    limits: &Limits,
    predicate: Option<&Predicate>,
) -> Result<Report, ProfileError> {
    let mut paths = Vec::new();
    inventory(input, &mut paths)?;
    paths.sort();
    paths.dedup();
    if paths.len() > limits.max_files {
        return Err(ProfileError::FileLimit {
            limit: limits.max_files,
        });
    }
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        files.push(profile_file(&path, limits, predicate)?);
    }
    let rows = files.iter().map(|f| f.rows).sum();
    let compressed_bytes = files.iter().map(|f| f.compressed_bytes).sum();
    let row_groups = files.iter().map(|f| f.row_groups.len()).sum();
    let reductions: Vec<f64> = files
        .iter()
        .filter_map(|f| f.predicate.as_ref().map(|p| p.estimated_scan_reduction))
        .collect();
    let estimated_scan_reduction = if reductions.is_empty() {
        None
    } else {
        Some(reductions.iter().sum::<f64>() / reductions.len() as f64)
    };
    Ok(Report {
        totals: Totals {
            files: files.len(),
            rows,
            compressed_bytes,
            row_groups,
            estimated_scan_reduction,
        },
        files,
    })
}

fn inventory(path: &Path, output: &mut Vec<PathBuf>) -> Result<(), ProfileError> {
    let metadata = fs::metadata(path).map_err(|source| ProfileError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if metadata.is_file() {
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("parquet"))
        {
            output.push(path.to_path_buf());
        }
    } else if metadata.is_dir() {
        let entries = fs::read_dir(path).map_err(|source| ProfileError::Io {
            path: path.display().to_string(),
            source,
        })?;
        for entry in entries {
            let entry = entry.map_err(|source| ProfileError::Io {
                path: path.display().to_string(),
                source,
            })?;
            inventory(&entry.path(), output)?;
        }
    }
    Ok(())
}

fn profile_file(
    path: &Path,
    limits: &Limits,
    predicate: Option<&Predicate>,
) -> Result<FileReport, ProfileError> {
    let display = path.display().to_string();
    let file = File::open(path).map_err(|source| ProfileError::Io {
        path: display.clone(),
        source,
    })?;
    let reader = SerializedFileReader::new(file).map_err(|e| ProfileError::Parquet {
        path: display.clone(),
        message: e.to_string(),
    })?;
    let metadata = reader.metadata();
    let schema = metadata.file_metadata().schema_descr();
    if schema.num_columns() > limits.max_columns {
        return Err(ProfileError::ColumnLimit {
            path: display,
            count: schema.num_columns(),
            limit: limits.max_columns,
        });
    }
    if metadata.num_row_groups() > limits.max_row_groups {
        return Err(ProfileError::RowGroupLimit {
            path: display,
            count: metadata.num_row_groups(),
            limit: limits.max_row_groups,
        });
    }
    let mut groups = Vec::with_capacity(metadata.num_row_groups());
    let mut diagnostics = Vec::new();
    let mut all_group_bytes = Vec::new();
    let mut rows = 0;
    for rg in metadata.row_groups() {
        rows += rg.num_rows();
        let bytes: i64 = rg.columns().iter().map(|c| c.compressed_size()).sum();
        all_group_bytes.push(bytes);
        let mut columns = Vec::with_capacity(schema.num_columns());
        let mut predicate_match = None;
        for (index, chunk) in rg.columns().iter().enumerate() {
            let descriptor = schema.column(index);
            let stats = chunk.statistics();
            let (min, max, null_count, diagnostic) = extract_stats(stats);
            let name = descriptor.name().to_string();
            if let Some(p) = predicate.filter(|p| p.column == name) {
                predicate_match = Some(match (&min, &max) {
                    (Some(min), Some(max)) => may_match(min, max, p).unwrap_or(true),
                    _ => true,
                });
            }
            if diagnostic.is_some() {
                diagnostics.push(format!(
                    "{}: {}",
                    name,
                    diagnostic.as_deref().unwrap_or_default()
                ));
            }
            columns.push(ColumnReport {
                name,
                physical_type: format!("{:?}", descriptor.physical_type()),
                min,
                max,
                null_count,
                diagnostic,
            });
        }
        groups.push(RowGroupReport {
            rows: rg.num_rows(),
            compressed_bytes: bytes,
            columns,
            predicate_may_match: predicate_match,
        });
    }
    let compressed_bytes = all_group_bytes.iter().sum();
    let skew_ratio = match (all_group_bytes.iter().min(), all_group_bytes.iter().max()) {
        (Some(min), Some(max)) if *min > 0 => Some(*max as f64 / *min as f64),
        _ => None,
    };
    let predicate_report = predicate.map(|p| {
        let matched: Vec<_> = groups
            .iter()
            .filter(|g| g.predicate_may_match.unwrap_or(true))
            .collect();
        let pruned = groups.len() - matched.len();
        let scanned_rows: i64 = matched.iter().map(|g| g.rows).sum();
        let reduction = if rows > 0 {
            1.0 - scanned_rows as f64 / rows as f64
        } else {
            0.0
        };
        let mut issues = Vec::new();
        if !groups
            .iter()
            .any(|g| g.columns.iter().any(|c| c.name == p.column))
        {
            issues.push(format!("predicate column '{}' is absent", p.column));
        }
        if groups
            .iter()
            .flat_map(|g| &g.columns)
            .filter(|c| c.name == p.column)
            .any(|c| c.min.is_none() || c.max.is_none())
        {
            issues.push(format!(
                "usable min/max statistics unavailable for '{}'",
                p.column
            ));
        }
        PredicateReport {
            column: p.column.clone(),
            row_groups_pruned: pruned,
            row_groups_total: groups.len(),
            estimated_rows_pruned: rows - scanned_rows,
            estimated_scan_reduction: reduction,
            diagnostics: issues,
        }
    });
    Ok(FileReport {
        path: display,
        rows,
        row_groups: groups,
        compressed_bytes,
        skew_ratio,
        predicate: predicate_report,
        diagnostics,
    })
}

fn extract_stats(
    stats: Option<&Statistics>,
) -> (Option<Scalar>, Option<Scalar>, Option<i64>, Option<String>) {
    let Some(stats) = stats else {
        return (None, None, None, Some("statistics absent".into()));
    };
    let null_count = stats
        .null_count_opt()
        .map(|count| count.min(i64::MAX as u64) as i64);
    macro_rules! pair {
        ($value:expr, $convert:expr) => {
            match ($value.min_opt(), $value.max_opt()) {
                (Some(min), Some(max)) => {
                    (Some($convert(min)), Some($convert(max)), null_count, None)
                }
                _ => (
                    None,
                    None,
                    null_count,
                    Some("min/max statistics absent".into()),
                ),
            }
        };
    }
    match stats {
        Statistics::Int64(value) => pair!(value, |v: &i64| Scalar::Integer(*v)),
        Statistics::Int32(value) => pair!(value, |v: &i32| Scalar::Integer(i64::from(*v))),
        Statistics::Boolean(value) => pair!(value, |v: &bool| Scalar::Boolean(*v)),
        Statistics::Float(value) => pair!(value, |v: &f32| Scalar::Float(f64::from(*v))),
        Statistics::Double(value) => pair!(value, |v: &f64| Scalar::Float(*v)),
        Statistics::ByteArray(value) => {
            if !value.min_is_exact() || !value.max_is_exact() {
                (
                    None,
                    None,
                    null_count,
                    Some("min/max statistics are truncated".into()),
                )
            } else {
                pair!(value, |v: &parquet::data_type::ByteArray| Scalar::Text(
                    String::from_utf8_lossy(v.data()).into_owned()
                ))
            }
        }
        Statistics::Int96(_) | Statistics::FixedLenByteArray(_) => (
            None,
            None,
            null_count,
            Some("statistics encoding unsupported".into()),
        ),
    }
}

fn compare(a: &Scalar, b: &Scalar) -> Option<Ordering> {
    match (a, b) {
        (Scalar::Integer(a), Scalar::Integer(b)) => Some(a.cmp(b)),
        (Scalar::Float(a), Scalar::Float(b)) => a.partial_cmp(b),
        (Scalar::Text(a), Scalar::Text(b)) => Some(a.as_bytes().cmp(b.as_bytes())),
        (Scalar::Boolean(a), Scalar::Boolean(b)) => Some(a.cmp(b)),
        _ => None,
    }
}
fn may_match(min: &Scalar, max: &Scalar, p: &Predicate) -> Option<bool> {
    let lo = compare(min, &p.value)?;
    let hi = compare(max, &p.value)?;
    Some(match p.op {
        CompareOp::Lt => lo == Ordering::Less,
        CompareOp::Le => lo != Ordering::Greater,
        CompareOp::Eq => lo != Ordering::Greater && hi != Ordering::Less,
        CompareOp::Ge => hi != Ordering::Less,
        CompareOp::Gt => hi == Ordering::Greater,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use parquet::basic::Compression;
    use parquet::file::properties::WriterProperties;
    use parquet::file::writer::SerializedFileWriter;
    use parquet::schema::parser::parse_message_type;
    use std::sync::Arc;

    fn fixture(path: &Path) {
        let schema =
            Arc::new(parse_message_type("message schema { REQUIRED INT64 value; }").unwrap());
        let props = Arc::new(
            WriterProperties::builder()
                .set_compression(Compression::UNCOMPRESSED)
                .build(),
        );
        let file = File::create(path).unwrap();
        let mut writer = SerializedFileWriter::new(file, schema, props).unwrap();
        for values in [&[1_i64, 2, 3][..], &[100_i64, 101, 102][..]] {
            let mut row_group = writer.next_row_group().unwrap();
            let mut column = row_group.next_column().unwrap().unwrap();
            match column.untyped() {
                parquet::column::writer::ColumnWriter::Int64ColumnWriter(writer) => {
                    writer.write_batch(values, None, None).unwrap();
                }
                _ => unreachable!(),
            }
            column.close().unwrap();
            row_group.close().unwrap();
        }
        writer.close().unwrap();
    }

    #[test]
    fn cli_profile_prunes_and_enforces_bounds_with_stable_json() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("sample.parquet");
        fixture(&file);
        let predicate = Predicate {
            column: "value".into(),
            op: CompareOp::Lt,
            value: Scalar::Integer(10),
        };
        let limits = Limits {
            max_files: 2,
            max_row_groups: 2,
            max_columns: 1,
        };
        let report = profile(&file, &limits, Some(&predicate)).unwrap();
        assert_eq!(
            report.files[0]
                .predicate
                .as_ref()
                .unwrap()
                .row_groups_pruned,
            1
        );
        assert_eq!(
            report.files[0]
                .predicate
                .as_ref()
                .unwrap()
                .estimated_scan_reduction,
            0.5
        );
        let first = serde_json::to_string(&report).unwrap();
        let second =
            serde_json::to_string(&profile(&file, &limits, Some(&predicate)).unwrap()).unwrap();
        assert_eq!(first, second);
        assert!(matches!(
            profile(
                &file,
                &Limits {
                    max_files: 2,
                    max_row_groups: 1,
                    max_columns: 1
                },
                None
            ),
            Err(ProfileError::RowGroupLimit { .. })
        ));
        assert!(matches!(
            profile(
                directory.path(),
                &Limits {
                    max_files: 0,
                    max_row_groups: 2,
                    max_columns: 1
                },
                None
            ),
            Err(ProfileError::FileLimit { .. })
        ));
    }
}
