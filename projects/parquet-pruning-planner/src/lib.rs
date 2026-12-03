use parquet::file::{
    reader::{FileReader, SerializedFileReader},
    statistics::Statistics,
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs::File,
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
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    Integer(i64),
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
    pub estimated_bytes_avoided: i64,
    pub uncertainty: bool,
    pub row_groups: Vec<GroupReport>,
}
#[derive(Debug, Clone, Serialize)]
pub struct GroupReport {
    pub index: usize,
    pub row_count: i64,
    pub scan_bytes: i64,
    pub selected: bool,
    pub uncertainty: bool,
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
        (Scalar::Integer(x), Scalar::Integer(y)) => Some(x.cmp(y)),
        (Scalar::Integer(x), Scalar::Number(y)) => compare_integer_float(*x, *y),
        (Scalar::Number(x), Scalar::Integer(y)) => {
            compare_integer_float(*y, *x).map(Ordering::reverse)
        }
        (Scalar::Number(x), Scalar::Number(y)) if x.is_finite() && y.is_finite() => {
            x.partial_cmp(y)
        }
        (Scalar::Text(x), Scalar::Text(y)) => Some(x.cmp(y)),
        (Scalar::Bool(x), Scalar::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

// Keep comparisons exact when an integer statistic lies beyond f64's exact
// integer range. Casting both sides to f64 can otherwise erase a real range
// boundary and incorrectly prune a matching row group.
fn compare_integer_float(integer: i64, float: f64) -> Option<Ordering> {
    if !float.is_finite() {
        return None;
    }
    const I64_UPPER_EXCLUSIVE: f64 = 9_223_372_036_854_775_808.0;
    const I64_LOWER_INCLUSIVE: f64 = -9_223_372_036_854_775_808.0;
    if float >= I64_UPPER_EXCLUSIVE {
        return Some(Ordering::Less);
    }
    if float < I64_LOWER_INCLUSIVE {
        return Some(Ordering::Greater);
    }

    let integral = float.trunc() as i64;
    match integer.cmp(&integral) {
        Ordering::Equal if float.fract() > 0.0 => Some(Ordering::Less),
        Ordering::Equal if float.fract() < 0.0 => Some(Ordering::Greater),
        ordering => Some(ordering),
    }
}
fn predicate_terms(p: &Predicate, max_terms: usize) -> Result<Vec<&Predicate>, String> {
    let mut pending = vec![p];
    let mut terms = Vec::new();
    let mut processed = 0usize;
    while let Some(node) = pending.pop() {
        if processed == max_terms {
            return Err("predicate term limit exceeded".into());
        }
        processed += 1;
        match node {
            Predicate::And { predicates } => {
                let remaining = max_terms
                    .saturating_sub(processed)
                    .saturating_sub(pending.len());
                if predicates.len() > remaining {
                    return Err("predicate term limit exceeded".into());
                }
                pending.extend(predicates.iter().rev());
            }
            _ => terms.push(node),
        }
    }
    Ok(terms)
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
    if stats
        .null_count
        .is_some_and(|count| count < 0 || count > group.row_count)
    {
        return Evidence {
            column: col.into(),
            decision: "unknown".into(),
            reason: "null_count is invalid".into(),
        };
    }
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
    if stats.null_count == Some(group.row_count) && group.row_count > 0 {
        return Evidence {
            column: col.into(),
            decision: "pruned".into(),
            reason: "all rows are null, so comparison cannot match".into(),
        };
    }
    if let Predicate::IsNotNull { .. } = p {
        return match stats.null_count {
            Some(n) if n == group.row_count => Evidence {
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
        (Some(min), Some(max)) => {
            let valid_bounds = compare(min, max).is_some_and(|order| !order.is_gt());
            if !valid_bounds {
                return Evidence {
                    column: col.into(),
                    decision: "unknown".into(),
                    reason: "statistics bounds are incompatible or reversed".into(),
                };
            }
            match range_excludes(p, min, max) {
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
            }
        }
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
    let terms = predicate_terms(predicate, max_terms)?;
    let mut output = Vec::new();
    let (mut total, mut selected_bytes, mut count, mut uncertainty) = (0i64, 0i64, 0usize, false);
    for (index, g) in groups.iter().enumerate() {
        if g.row_count < 0 {
            return Err(format!("row group {index} has negative row_count"));
        }
        if g.scan_bytes < 0 {
            return Err(format!("row group {index} has negative scan_bytes"));
        }
        let evidence: Vec<_> = terms.iter().map(|p| evidence(p, g, partitions)).collect();
        let selected = !evidence.iter().any(|e| e.decision == "pruned");
        let group_uncertainty = evidence.iter().any(|e| e.decision == "unknown");
        uncertainty |= group_uncertainty;
        total = total
            .checked_add(g.scan_bytes)
            .ok_or_else(|| "total scan_bytes overflow".to_string())?;
        if selected {
            count += 1;
            selected_bytes = selected_bytes
                .checked_add(g.scan_bytes)
                .ok_or_else(|| "selected scan_bytes overflow".to_string())?;
        }
        output.push(GroupReport {
            index,
            row_count: g.row_count,
            scan_bytes: g.scan_bytes,
            selected,
            uncertainty: group_uncertainty,
            evidence,
        });
    }
    Ok(Report {
        file,
        total_row_groups: groups.len(),
        selected_row_groups: count,
        total_scan_bytes: total,
        estimated_scan_bytes: selected_bytes,
        estimated_bytes_avoided: total.saturating_sub(selected_bytes),
        uncertainty,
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
            Some(Scalar::Integer(*v.min_opt()? as i64)),
            Some(Scalar::Integer(*v.max_opt()? as i64)),
            v.null_count_opt().map(|n| n as i64),
        ),
        Statistics::Int64(v) => (
            Some(Scalar::Integer(*v.min_opt()?)),
            Some(Scalar::Integer(*v.max_opt()?)),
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
fn check_metadata_bound<R: Read + Seek>(mut input: R, max: u64) -> Result<R, String> {
    let file_len = input.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if file_len < 8 {
        return Err("Parquet footer is missing".into());
    }
    input.seek(SeekFrom::End(-8)).map_err(|e| e.to_string())?;
    let mut footer = [0; 8];
    input.read_exact(&mut footer).map_err(|e| e.to_string())?;
    if &footer[4..] != b"PAR1" {
        return Err("Parquet footer magic is invalid".into());
    }
    let metadata_len = u32::from_le_bytes([footer[0], footer[1], footer[2], footer[3]]) as u64;
    let bounded_len = metadata_len
        .checked_add(8)
        .ok_or_else(|| "Parquet metadata length overflow".to_string())?;
    if bounded_len > file_len {
        return Err("Parquet metadata length exceeds file size".into());
    }
    if bounded_len > max {
        return Err(format!(
            "file metadata bound exceeded: {bounded_len} > {max} bytes"
        ));
    }
    input.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    Ok(input)
}
pub fn plan_file(
    path: impl AsRef<Path>,
    predicate: &Predicate,
    max_metadata_bytes: u64,
    max_predicate_terms: usize,
) -> Result<Report, String> {
    let path = path.as_ref();
    let file = File::open(path).map_err(|e| e.to_string())?;
    let file = check_metadata_bound(file, max_metadata_bytes)?;
    let reader = SerializedFileReader::new(file).map_err(|e| e.to_string())?;
    let md = reader.metadata();
    if md.num_row_groups() > 100_000 {
        return Err("row-group limit exceeded".into());
    }
    let names = md.file_metadata().schema_descr().columns();
    let mut groups = Vec::new();
    for rg in md.row_groups() {
        let mut columns = BTreeMap::new();
        let mut scan_bytes = 0i64;
        for (i, c) in names.iter().enumerate() {
            scan_bytes = scan_bytes
                .checked_add(rg.column(i).compressed_size())
                .ok_or_else(|| "row-group compressed size overflow".to_string())?;
            if let Some(s) = rg.column(i).statistics().and_then(decode) {
                columns.insert(c.name().to_string(), s);
            }
        }
        groups.push(MetadataGroup {
            row_count: rg.num_rows(),
            scan_bytes,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn group(columns: BTreeMap<String, ColumnStatistics>) -> MetadataGroup {
        MetadataGroup {
            row_count: 10,
            scan_bytes: 100,
            columns,
        }
    }

    #[test]
    fn missing_statistics_are_retained_and_costed_as_uncertain() {
        let metadata = Metadata {
            file: "fixture.parquet".into(),
            row_groups: vec![group(BTreeMap::new())],
            partitions: BTreeMap::new(),
        };
        let predicate = Predicate::Ge {
            column: "x".into(),
            value: Scalar::Number(10.0),
        };
        let report = plan_metadata(&metadata, &predicate, 8).unwrap();
        assert!(report.row_groups[0].selected);
        assert!(report.uncertainty);
        assert_eq!(report.estimated_scan_bytes, 100);
        assert_eq!(report.estimated_bytes_avoided, 0);
        assert_eq!(
            report.row_groups[0].evidence[0].reason,
            "column statistics are missing"
        );
    }

    #[test]
    fn inclusive_boundaries_are_retained_and_outside_ranges_are_pruned() {
        let mut columns = BTreeMap::new();
        columns.insert(
            "x".into(),
            ColumnStatistics {
                min: Some(Scalar::Number(10.0)),
                max: Some(Scalar::Number(20.0)),
                null_count: Some(0),
                truncated: false,
            },
        );
        let metadata = Metadata {
            file: "fixture.parquet".into(),
            row_groups: vec![group(columns.clone()), group(columns)],
            partitions: BTreeMap::new(),
        };
        let boundary = Predicate::Eq {
            column: "x".into(),
            value: Scalar::Number(10.0),
        };
        let report = plan_metadata(&metadata, &boundary, 8).unwrap();
        assert_eq!(report.selected_row_groups, 2);
        assert_eq!(report.estimated_scan_bytes, 200);
        assert!(!report.uncertainty);
        assert_eq!(
            report.row_groups[0].evidence[0].reason,
            "statistics [Number(10.0), Number(20.0)] overlap predicate"
        );

        let outside = Predicate::Gt {
            column: "x".into(),
            value: Scalar::Number(20.0),
        };
        let report = plan_metadata(&metadata, &outside, 8).unwrap();
        assert_eq!(report.selected_row_groups, 0);
        assert_eq!(report.estimated_bytes_avoided, 200);
    }

    #[test]
    fn reversed_bounds_and_all_null_comparisons_never_create_false_negatives() {
        let invalid = ColumnStatistics {
            min: Some(Scalar::Number(20.0)),
            max: Some(Scalar::Number(10.0)),
            null_count: None,
            truncated: false,
        };
        let all_null = ColumnStatistics {
            min: Some(Scalar::Number(100.0)),
            max: Some(Scalar::Number(200.0)),
            null_count: Some(10),
            truncated: false,
        };
        let metadata = Metadata {
            file: "fixture.parquet".into(),
            row_groups: vec![group(BTreeMap::from([
                ("bad".into(), invalid),
                ("nulls".into(), all_null),
            ]))],
            partitions: BTreeMap::new(),
        };
        let predicate = Predicate::And {
            predicates: vec![
                Predicate::Gt {
                    column: "bad".into(),
                    value: Scalar::Number(100.0),
                },
                Predicate::Eq {
                    column: "nulls".into(),
                    value: Scalar::Number(150.0),
                },
            ],
        };
        let report = plan_metadata(&metadata, &predicate, 8).unwrap();
        assert!(!report.row_groups[0].selected);
        assert_eq!(report.row_groups[0].evidence[0].decision, "unknown");
        assert_eq!(
            report.row_groups[0].evidence[1].reason,
            "all rows are null, so comparison cannot match"
        );
        assert!(report.uncertainty);
    }

    #[test]
    fn predicate_bound_counts_conjunction_nodes() {
        let predicate = Predicate::And {
            predicates: vec![Predicate::Eq {
                column: "x".into(),
                value: Scalar::Number(1.0),
            }],
        };
        let metadata = Metadata {
            file: "fixture.parquet".into(),
            row_groups: vec![],
            partitions: BTreeMap::new(),
        };
        assert_eq!(
            plan_metadata(&metadata, &predicate, 1).unwrap_err(),
            "predicate term limit exceeded"
        );
    }

    #[test]
    fn int64_statistics_keep_precision_at_f64_boundaries() {
        let boundary = 9_007_199_254_740_992i64;
        let columns_with_matching_value = BTreeMap::from([(
            "x".into(),
            ColumnStatistics {
                min: Some(Scalar::Integer(boundary)),
                max: Some(Scalar::Integer(boundary + 1)),
                null_count: Some(0),
                truncated: false,
            },
        )]);
        let columns_without_matching_value = BTreeMap::from([(
            "x".into(),
            ColumnStatistics {
                min: Some(Scalar::Integer(boundary - 1)),
                max: Some(Scalar::Integer(boundary)),
                null_count: Some(0),
                truncated: false,
            },
        )]);
        let metadata = Metadata {
            file: "fixture.parquet".into(),
            row_groups: vec![
                group(columns_with_matching_value),
                group(columns_without_matching_value),
            ],
            partitions: BTreeMap::new(),
        };
        let predicate = Predicate::Gt {
            column: "x".into(),
            value: Scalar::Number(boundary as f64),
        };

        let report = plan_metadata(&metadata, &predicate, 8).unwrap();
        assert_eq!(report.selected_row_groups, 1);
        assert_eq!(report.estimated_scan_bytes, 100);
        assert_eq!(report.estimated_bytes_avoided, 100);
        assert_eq!(report.row_groups[0].evidence[0].decision, "possible");
        assert_eq!(report.row_groups[1].evidence[0].decision, "pruned");

        let parsed: Scalar = serde_json::from_str("9007199254740993").unwrap();
        assert_eq!(parsed, Scalar::Integer(boundary + 1));
    }

    #[test]
    fn partial_nulls_and_truncated_ranges_remain_conservative() {
        let partial_null = ColumnStatistics {
            min: Some(Scalar::Integer(10)),
            max: Some(Scalar::Integer(20)),
            null_count: Some(9),
            truncated: false,
        };
        let truncated = ColumnStatistics {
            truncated: true,
            ..partial_null.clone()
        };
        let metadata = Metadata {
            file: "fixture.parquet".into(),
            row_groups: vec![group(BTreeMap::from([
                ("x".into(), partial_null),
                ("y".into(), truncated),
            ]))],
            partitions: BTreeMap::new(),
        };

        let is_null = Predicate::IsNull { column: "x".into() };
        let report = plan_metadata(&metadata, &is_null, 8).unwrap();
        assert!(report.row_groups[0].selected);
        assert_eq!(report.row_groups[0].evidence[0].decision, "possible");
        assert!(!report.uncertainty);

        let outside = Predicate::And {
            predicates: vec![
                Predicate::Gt {
                    column: "x".into(),
                    value: Scalar::Integer(20),
                },
                Predicate::Gt {
                    column: "y".into(),
                    value: Scalar::Integer(20),
                },
            ],
        };
        let report = plan_metadata(&metadata, &outside, 8).unwrap();
        assert!(!report.row_groups[0].selected);
        assert_eq!(report.row_groups[0].evidence[0].decision, "pruned");
        assert_eq!(report.row_groups[0].evidence[1].decision, "unknown");
        assert!(report.uncertainty);
        assert_eq!(report.estimated_scan_bytes, 0);
        assert_eq!(report.estimated_bytes_avoided, 100);
    }

    #[test]
    fn negative_scan_bytes_are_rejected_before_cost_reporting() {
        let metadata = Metadata {
            file: "invalid.json".into(),
            row_groups: vec![MetadataGroup {
                row_count: 1,
                scan_bytes: -1,
                columns: BTreeMap::new(),
            }],
            partitions: BTreeMap::new(),
        };
        let predicate = Predicate::Eq {
            column: "x".into(),
            value: Scalar::Integer(1),
        };
        assert_eq!(
            plan_metadata(&metadata, &predicate, 8).unwrap_err(),
            "row group 0 has negative scan_bytes"
        );
    }
}
