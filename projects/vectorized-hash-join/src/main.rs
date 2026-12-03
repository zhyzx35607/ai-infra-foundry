use std::collections::BTreeSet;
use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use serde_json::{Map, Number, Value};
use vectorized_hash_join::{
    hash_join, Column, ColumnData, JoinKind, JoinOptions, NullKeyPolicy, RowOrder, ValidityMask,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputFormat {
    Jsonl,
    Csv,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KeyType {
    I64,
    U64,
    F64,
    Bool,
    Bytes,
}

struct Table {
    rows: Vec<Map<String, Value>>,
    headers: Vec<String>,
}

struct Config {
    left_path: PathBuf,
    right_path: PathBuf,
    key_name: String,
    format: InputFormat,
    join_kind: JoinKind,
    null_policy: NullKeyPolicy,
    probe_batch_width: usize,
    row_order: RowOrder,
    diagnostics: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        eprintln!("{}", usage());
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let Some(config) = parse_args()? else {
        println!("{}", usage());
        return Ok(());
    };

    let left = read_table(&config.left_path, config.format)?;
    let right = read_table(&config.right_path, config.format)?;
    if config.format == InputFormat::Csv {
        for (side, table) in [("left", &left), ("right", &right)] {
            if !table
                .headers
                .iter()
                .any(|header| header == &config.key_name)
            {
                return Err(input_error(format!(
                    "{} CSV header has no key column {:?}",
                    side, config.key_name
                )));
            }
        }
    }
    let left_values = key_values(&left, &config.key_name)?;
    let right_values = key_values(&right, &config.key_name)?;
    let left_type = infer_key_type(&left_values, config.format)?;
    let right_type = infer_key_type(&right_values, config.format)?;
    let key_type = match (left_type, right_type) {
        (Some(left_type), Some(right_type)) if left_type == right_type => left_type,
        (Some(left_type), Some(right_type)) => {
            return Err(input_error(format!(
                "key types differ between inputs ({left_type:?} and {right_type:?})"
            )));
        }
        (Some(key_type), None) | (None, Some(key_type)) => key_type,
        (None, None) => match config.format {
            InputFormat::Jsonl => KeyType::Bytes,
            InputFormat::Csv => KeyType::Bytes,
        },
    };

    let left_keys = make_key_column("left.key", &left_values, key_type, config.format)?;
    let right_keys = make_key_column("right.key", &right_values, key_type, config.format)?;
    let options = JoinOptions {
        kind: config.join_kind,
        null_key_policy: config.null_policy,
        probe_batch_width: config.probe_batch_width,
        row_order: config.row_order,
        ..JoinOptions::default()
    };
    let result = hash_join(&left_keys, &right_keys, options)?;

    if config.diagnostics {
        eprintln!(
            "left_rows={} right_rows={} output_rows={} matched_pairs={} unmatched_left_rows={} unmatched_right_rows={}",
            result.diagnostics.left_rows,
            result.diagnostics.right_rows,
            result.diagnostics.output_rows,
            result.diagnostics.matched_pairs,
            result.diagnostics.unmatched_left_rows,
            result.diagnostics.unmatched_right_rows,
        );
    }

    match config.format {
        InputFormat::Jsonl => write_jsonl(&left, &right, &result.selection)?,
        InputFormat::Csv => write_csv(&left, &right, &result.selection)?,
    }
    Ok(())
}

fn parse_args() -> Result<Option<Config>, Box<dyn Error>> {
    let mut left_path = None;
    let mut right_path = None;
    let mut key_name = None;
    let mut format = None;
    let mut join_kind = JoinKind::Inner;
    let mut null_policy = NullKeyPolicy::NeverMatch;
    let mut probe_batch_width = 1024usize;
    let mut row_order = RowOrder::ProbeThenBuild;
    let mut diagnostics = false;

    let args: Vec<String> = env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        if flag == "--help" || flag == "-h" {
            return Ok(None);
        }
        if flag == "--diagnostics" {
            diagnostics = true;
            index += 1;
            continue;
        }
        let value = args
            .get(index + 1)
            .ok_or_else(|| input_error(format!("{flag} requires a value")))?;
        match flag {
            "--left" => left_path = Some(PathBuf::from(value)),
            "--right" => right_path = Some(PathBuf::from(value)),
            "--key" => key_name = Some(value.clone()),
            "--format" => {
                format = Some(match value.as_str() {
                    "jsonl" => InputFormat::Jsonl,
                    "csv" => InputFormat::Csv,
                    _ => return Err(input_error("--format must be jsonl or csv")),
                })
            }
            "--join" => {
                join_kind = match value.as_str() {
                    "inner" => JoinKind::Inner,
                    "left" => JoinKind::Left,
                    "full" => JoinKind::Full,
                    _ => return Err(input_error("--join must be inner, left, or full")),
                }
            }
            "--null-keys" => {
                null_policy = match value.as_str() {
                    "never" => NullKeyPolicy::NeverMatch,
                    "equal" => NullKeyPolicy::MatchNulls,
                    _ => return Err(input_error("--null-keys must be never or equal")),
                }
            }
            "--probe-batch-width" => {
                probe_batch_width = value
                    .parse()
                    .map_err(|_| input_error("--probe-batch-width must be a positive integer"))?;
                if probe_batch_width == 0 {
                    return Err(input_error("--probe-batch-width must be greater than zero"));
                }
            }
            "--row-order" => {
                row_order = match value.as_str() {
                    "probe" => RowOrder::ProbeThenBuild,
                    "build" => RowOrder::BuildThenProbe,
                    _ => return Err(input_error("--row-order must be probe or build")),
                }
            }
            _ => return Err(input_error(format!("unknown argument {flag}"))),
        }
        index += 2;
    }

    Ok(Some(Config {
        left_path: left_path.ok_or_else(|| input_error("missing --left"))?,
        right_path: right_path.ok_or_else(|| input_error("missing --right"))?,
        key_name: key_name.ok_or_else(|| input_error("missing --key"))?,
        format: format.ok_or_else(|| input_error("missing --format"))?,
        join_kind,
        null_policy,
        probe_batch_width,
        row_order,
        diagnostics,
    }))
}

fn read_table(path: &PathBuf, format: InputFormat) -> Result<Table, Box<dyn Error>> {
    match format {
        InputFormat::Jsonl => read_jsonl(path),
        InputFormat::Csv => read_csv(path),
    }
}

fn read_jsonl(path: &PathBuf) -> Result<Table, Box<dyn Error>> {
    let reader = BufReader::new(File::open(path)?);
    let mut rows = Vec::new();
    let mut header_names = BTreeSet::new();
    for (line_number, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(&line).map_err(|error| {
            input_error(format!("{}:{}: {error}", path.display(), line_number + 1))
        })?;
        let row = match value {
            Value::Object(row) => row,
            _ => {
                return Err(input_error(format!(
                    "{}:{}: each JSONL row must be an object",
                    path.display(),
                    line_number + 1
                )))
            }
        };
        header_names.extend(row.keys().cloned());
        rows.push(row);
    }
    Ok(Table {
        rows,
        headers: header_names.into_iter().collect(),
    })
}

fn read_csv(path: &PathBuf) -> Result<Table, Box<dyn Error>> {
    let mut reader = csv::ReaderBuilder::new().from_path(path)?;
    let headers: Vec<String> = reader.headers()?.iter().map(str::to_owned).collect();
    if headers.iter().collect::<BTreeSet<_>>().len() != headers.len() {
        return Err(input_error(format!(
            "{} contains duplicate CSV column names",
            path.display()
        )));
    }
    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record?;
        let mut row = Map::new();
        for (name, value) in headers.iter().zip(record.iter()) {
            row.insert(name.clone(), Value::String(value.to_owned()));
        }
        rows.push(row);
    }
    Ok(Table { rows, headers })
}

fn key_values(table: &Table, key_name: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    table
        .rows
        .iter()
        .enumerate()
        .map(|(row_index, row)| {
            row.get(key_name).cloned().ok_or_else(|| {
                input_error(format!(
                    "row {} has no key field {:?}",
                    row_index + 1,
                    key_name
                ))
            })
        })
        .collect()
}

fn infer_key_type(
    values: &[Value],
    format: InputFormat,
) -> Result<Option<KeyType>, Box<dyn Error>> {
    let present: Vec<&Value> = values
        .iter()
        .filter(|value| !is_null_key(value, format))
        .collect();
    if present.is_empty() {
        return Ok(None);
    }

    match format {
        InputFormat::Csv => {
            let strings: Vec<&str> = present
                .iter()
                .map(|value| value.as_str().expect("CSV reader stores fields as strings"))
                .collect();
            if strings.iter().all(|value| value.parse::<i64>().is_ok()) {
                Ok(Some(KeyType::I64))
            } else if strings.iter().all(|value| value.parse::<u64>().is_ok()) {
                Ok(Some(KeyType::U64))
            } else if strings.iter().all(|value| value.parse::<f64>().is_ok())
                && strings
                    .iter()
                    .any(|value| value.contains('.') || value.contains('e') || value.contains('E'))
            {
                Ok(Some(KeyType::F64))
            } else if strings.iter().all(|value| parse_bool(value).is_some()) {
                Ok(Some(KeyType::Bool))
            } else {
                Ok(Some(KeyType::Bytes))
            }
        }
        InputFormat::Jsonl => infer_json_key_type(&present),
    }
}

fn infer_json_key_type(values: &[&Value]) -> Result<Option<KeyType>, Box<dyn Error>> {
    let first = values[0];
    let first_type = match first {
        Value::String(_) => KeyType::Bytes,
        Value::Bool(_) => KeyType::Bool,
        Value::Number(number) if number.is_f64() => KeyType::F64,
        Value::Number(number) if number.as_i64().is_some() => KeyType::I64,
        Value::Number(number) if number.as_u64().is_some() => KeyType::U64,
        _ => {
            return Err(input_error(
                "key values must be strings, numbers, booleans, or null",
            ))
        }
    };

    for value in &values[1..] {
        let compatible = match (first_type, *value) {
            (KeyType::Bytes, Value::String(_)) => true,
            (KeyType::Bool, Value::Bool(_)) => true,
            (KeyType::F64, Value::Number(number)) => number.is_f64(),
            (KeyType::I64, Value::Number(number)) => number.as_i64().is_some(),
            (KeyType::U64, Value::Number(number)) => number.as_u64().is_some(),
            _ => false,
        };
        if !compatible {
            return Err(input_error(
                "a JSONL key column must use one scalar type, excluding nulls",
            ));
        }
    }
    Ok(Some(first_type))
}

fn is_null_key(value: &Value, format: InputFormat) -> bool {
    match format {
        InputFormat::Jsonl => value.is_null(),
        InputFormat::Csv => value.as_str().is_some_and(str::is_empty),
    }
}

fn make_key_column(
    name: &str,
    values: &[Value],
    key_type: KeyType,
    format: InputFormat,
) -> Result<Column, Box<dyn Error>> {
    let mut validity = Vec::with_capacity(values.len());
    match key_type {
        KeyType::I64 => {
            let mut keys = Vec::with_capacity(values.len());
            for value in values {
                let is_valid = !is_null_key(value, format);
                validity.push(is_valid);
                keys.push(if is_valid { key_i64(value, format)? } else { 0 });
            }
            Ok(Column::new(
                name.to_owned(),
                ColumnData::I64(keys),
                ValidityMask::from_bools(&validity),
            )?)
        }
        KeyType::U64 => {
            let mut keys = Vec::with_capacity(values.len());
            for value in values {
                let is_valid = !is_null_key(value, format);
                validity.push(is_valid);
                keys.push(if is_valid { key_u64(value, format)? } else { 0 });
            }
            Ok(Column::new(
                name.to_owned(),
                ColumnData::U64(keys),
                ValidityMask::from_bools(&validity),
            )?)
        }
        KeyType::F64 => {
            let mut keys = Vec::with_capacity(values.len());
            for value in values {
                let is_valid = !is_null_key(value, format);
                validity.push(is_valid);
                keys.push(if is_valid {
                    key_f64(value, format)?
                } else {
                    0.0
                });
            }
            Ok(Column::new(
                name.to_owned(),
                ColumnData::F64(keys),
                ValidityMask::from_bools(&validity),
            )?)
        }
        KeyType::Bool => {
            let mut keys = Vec::with_capacity(values.len());
            for value in values {
                let is_valid = !is_null_key(value, format);
                validity.push(is_valid);
                keys.push(if is_valid {
                    key_bool(value, format)?
                } else {
                    false
                });
            }
            Ok(Column::new(
                name.to_owned(),
                ColumnData::Bool(keys),
                ValidityMask::from_bools(&validity),
            )?)
        }
        KeyType::Bytes => {
            let mut keys = Vec::with_capacity(values.len());
            for value in values {
                let is_valid = !is_null_key(value, format);
                validity.push(is_valid);
                keys.push(if is_valid {
                    key_bytes(value, format)?.into_bytes()
                } else {
                    Vec::new()
                });
            }
            Ok(Column::new(
                name.to_owned(),
                ColumnData::Bytes(keys),
                ValidityMask::from_bools(&validity),
            )?)
        }
    }
}

fn key_i64(value: &Value, format: InputFormat) -> Result<i64, Box<dyn Error>> {
    match format {
        InputFormat::Jsonl => value
            .as_i64()
            .ok_or_else(|| input_error("integer key is outside the i64 range")),
        InputFormat::Csv => value
            .as_str()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| input_error("invalid i64 key")),
    }
}

fn key_u64(value: &Value, format: InputFormat) -> Result<u64, Box<dyn Error>> {
    match format {
        InputFormat::Jsonl => value
            .as_u64()
            .ok_or_else(|| input_error("integer key is outside the u64 range")),
        InputFormat::Csv => value
            .as_str()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| input_error("invalid u64 key")),
    }
}

fn key_f64(value: &Value, format: InputFormat) -> Result<f64, Box<dyn Error>> {
    let key = match format {
        InputFormat::Jsonl => value.as_f64(),
        InputFormat::Csv => value.as_str().and_then(|value| value.parse().ok()),
    }
    .ok_or_else(|| input_error("invalid f64 key"))?;
    if !key.is_finite() {
        return Err(input_error(
            "non-finite floating-point keys are unsupported",
        ));
    }
    Ok(key)
}

fn key_bool(value: &Value, format: InputFormat) -> Result<bool, Box<dyn Error>> {
    match format {
        InputFormat::Jsonl => value
            .as_bool()
            .ok_or_else(|| input_error("invalid boolean key")),
        InputFormat::Csv => value
            .as_str()
            .and_then(parse_bool)
            .ok_or_else(|| input_error("invalid boolean key")),
    }
}

fn key_bytes(value: &Value, format: InputFormat) -> Result<String, Box<dyn Error>> {
    match format {
        InputFormat::Jsonl => value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| input_error("byte-slice keys require JSON strings")),
        InputFormat::Csv => value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| input_error("invalid CSV text key")),
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn write_jsonl(
    left: &Table,
    right: &Table,
    selection: &vectorized_hash_join::SelectionVector,
) -> Result<(), Box<dyn Error>> {
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    for (left_index, right_index) in selection.left.iter().zip(&selection.right) {
        let row = serde_json::json!({
            "left": left_index.map(|index| Value::Object(left.rows[index].clone())).unwrap_or(Value::Null),
            "right": right_index.map(|index| Value::Object(right.rows[index].clone())).unwrap_or(Value::Null),
        });
        serde_json::to_writer(&mut writer, &row)?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;
    Ok(())
}

fn write_csv(
    left: &Table,
    right: &Table,
    selection: &vectorized_hash_join::SelectionVector,
) -> Result<(), Box<dyn Error>> {
    let mut writer = csv::WriterBuilder::new().from_writer(io::stdout().lock());
    let mut header = Vec::with_capacity(left.headers.len() + right.headers.len());
    header.extend(left.headers.iter().map(|name| format!("left.{name}")));
    header.extend(right.headers.iter().map(|name| format!("right.{name}")));
    writer.write_record(&header)?;

    for (left_index, right_index) in selection.left.iter().zip(&selection.right) {
        let mut output = Vec::with_capacity(header.len());
        append_csv_values(
            &mut output,
            left_index.map(|index| &left.rows[index]),
            &left.headers,
        );
        append_csv_values(
            &mut output,
            right_index.map(|index| &right.rows[index]),
            &right.headers,
        );
        writer.write_record(&output)?;
    }
    writer.flush()?;
    Ok(())
}

fn append_csv_values(
    output: &mut Vec<String>,
    row: Option<&Map<String, Value>>,
    headers: &[String],
) {
    for name in headers {
        let value = row.and_then(|row| row.get(name));
        output.push(match value {
            Some(Value::Null) | None => String::new(),
            Some(Value::String(value)) => value.clone(),
            Some(Value::Number(value)) => number_to_string(value),
            Some(Value::Bool(value)) => value.to_string(),
            Some(other) => other.to_string(),
        });
    }
}

fn number_to_string(number: &Number) -> String {
    number.to_string()
}

fn input_error(message: impl Into<String>) -> Box<dyn Error> {
    Box::new(io::Error::new(io::ErrorKind::InvalidInput, message.into()))
}

fn usage() -> &'static str {
    "Usage: vectorized-hash-join --left FILE --right FILE --format jsonl|csv --key COLUMN [--join inner|left|full] [--null-keys never|equal] [--probe-batch-width N] [--row-order probe|build] [--diagnostics]\n\
Reads object-per-line JSONL or headered CSV on both inputs and writes joined rows to stdout.\n\
JSONL output contains left and right objects, using null for an unmatched side. CSV output prefixes column names with left. and right.\n\
Empty CSV key fields and JSON null keys are null. Null keys never match by default.\n\
JSONL key types follow their non-null scalar values. CSV keys infer integer, float, or boolean when the whole column fits, and bytes otherwise. Inferred key types must agree across inputs. --diagnostics writes cardinality counts to stderr."
}
