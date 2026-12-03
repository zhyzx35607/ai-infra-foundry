use binary_layout_analyzer::json::{stringify, Value};
use binary_layout_analyzer::layout::{
    Diagnostic, FieldDifference, FieldLayout, PaddingRange, RecordLayout,
};
use binary_layout_analyzer::schema::{parse_schema, Endianness, Schema};
use binary_layout_analyzer::{analyze, AnalysisReport, ProfileComparison, ProfileLayout};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;

const MAX_INPUT_BYTES: usize = 1 << 20;
const USAGE: &str = "Usage: binary-layout-analyzer [--record NAME] [--profile NAME | --compare LEFT,RIGHT] [--pretty] [SCHEMA.json]\nReads the schema from stdin when no file is given. With no profile selector, it lays out all profiles and compares every pair.";

#[derive(Default)]
struct Options {
    record: Option<String>,
    profile: Option<String>,
    compare: Option<(String, String)>,
    input: Option<PathBuf>,
    pretty: bool,
    help: bool,
}

fn main() {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            std::process::exit(2);
        }
    };
    if options.help {
        println!("{USAGE}");
        return;
    }

    let input = match read_input(options.input.as_ref()) {
        Ok(input) => input,
        Err(error) => fail(&error, options.pretty, 2),
    };
    let schema = match parse_schema(&input) {
        Ok(schema) => schema,
        Err(error) => fail(&error, options.pretty, 1),
    };
    let record = match select_record(&schema, options.record.as_deref()) {
        Ok(record) => record,
        Err(error) => fail(&error, options.pretty, 1),
    };
    let profiles = match select_profiles(&schema, &options) {
        Ok(profiles) => profiles,
        Err(error) => fail(&error, options.pretty, 1),
    };

    match analyze(&schema, record, &profiles) {
        Ok(report) => {
            let value = report_value(&report, &schema);
            println!("{}", stringify(&value, options.pretty));
        }
        Err(diagnostics) => {
            let value = object([
                ("ok", Value::Bool(false)),
                (
                    "diagnostics",
                    Value::Array(diagnostics.iter().map(diagnostic_value).collect()),
                ),
            ]);
            println!("{}", stringify(&value, options.pretty));
            std::process::exit(1);
        }
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => options.help = true,
            "--pretty" => options.pretty = true,
            "--record" => {
                options.record = Some(next_value(&mut args, "--record")?);
            }
            "--profile" => {
                if options.profile.is_some() {
                    return Err("--profile may only be specified once".to_owned());
                }
                options.profile = Some(next_value(&mut args, "--profile")?);
            }
            "--compare" => {
                if options.compare.is_some() {
                    return Err("--compare may only be specified once".to_owned());
                }
                let pair = next_value(&mut args, "--compare")?;
                let Some((left, right)) = pair.split_once(',') else {
                    return Err("--compare expects LEFT,RIGHT".to_owned());
                };
                if left.is_empty() || right.is_empty() || right.contains(',') {
                    return Err("--compare expects exactly two non-empty profile names".to_owned());
                }
                options.compare = Some((left.to_owned(), right.to_owned()));
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option `{value}`"));
            }
            value => {
                if options.input.replace(PathBuf::from(value)).is_some() {
                    return Err("only one schema input file may be specified".to_owned());
                }
            }
        }
    }
    if options.profile.is_some() && options.compare.is_some() {
        return Err("use either --profile or --compare, not both".to_owned());
    }
    Ok(options)
}

fn next_value(args: &mut impl Iterator<Item = String>, option: &str) -> Result<String, String> {
    args.next()
        .filter(|value| !value.starts_with('-'))
        .ok_or_else(|| format!("{option} requires a value"))
}

fn read_input(path: Option<&PathBuf>) -> Result<String, String> {
    let mut reader: Box<dyn Read> = match path {
        Some(path) => Box::new(
            File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?,
        ),
        None => Box::new(io::stdin()),
    };
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read schema input: {error}"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "schema is larger than the {MAX_INPUT_BYTES}-byte input limit"
        ));
    }
    String::from_utf8(bytes).map_err(|error| format!("schema input is not UTF-8: {error}"))
}

fn select_record<'a>(schema: &'a Schema, requested: Option<&'a str>) -> Result<&'a str, String> {
    match requested {
        Some(name) if schema.records.contains_key(name) => Ok(name),
        Some(name) => Err(format!("record `{name}` is not defined")),
        None => schema
            .root
            .as_deref()
            .or_else(|| schema.records.keys().next().map(String::as_str))
            .ok_or_else(|| "schema has no records".to_owned()),
    }
}

fn select_profiles(schema: &Schema, options: &Options) -> Result<Vec<String>, String> {
    if let Some((left, right)) = &options.compare {
        return Ok(vec![left.clone(), right.clone()]);
    }
    if let Some(profile) = &options.profile {
        return Ok(vec![profile.clone()]);
    }
    if schema.profiles.is_empty() {
        return Err("schema must declare at least one profile".to_owned());
    }
    Ok(schema.profiles.keys().cloned().collect())
}

fn fail(message: &str, pretty: bool, code: i32) -> ! {
    let value = object([
        ("ok", Value::Bool(false)),
        ("error", Value::String(message.to_owned())),
    ]);
    println!("{}", stringify(&value, pretty));
    std::process::exit(code);
}

fn report_value(report: &AnalysisReport, schema: &Schema) -> Value {
    let comparisons = report
        .comparisons
        .iter()
        .map(|comparison| comparison_value(comparison, schema))
        .collect();
    object([
        ("ok", Value::Bool(true)),
        ("record", Value::String(report.record.clone())),
        (
            "layouts",
            Value::Array(report.layouts.iter().map(profile_layout_value).collect()),
        ),
        ("comparisons", Value::Array(comparisons)),
    ])
}

fn profile_layout_value(profile: &ProfileLayout) -> Value {
    object([
        ("name", Value::String(profile.name.clone())),
        ("endianness", endianness_value(profile.endianness)),
        ("packing", optional_number(profile.packing)),
        ("max_alignment", optional_number(profile.max_alignment)),
        ("padding_bytes", Value::Number(profile.padding_bytes)),
        ("layout", layout_value(&profile.layout)),
    ])
}

fn layout_value(layout: &RecordLayout) -> Value {
    object([
        ("record", Value::String(layout.record.clone())),
        ("profile", Value::String(layout.profile.clone())),
        ("size", Value::Number(layout.size)),
        ("alignment", Value::Number(layout.alignment)),
        (
            "fields",
            Value::Array(layout.fields.iter().map(field_value).collect()),
        ),
        (
            "padding",
            Value::Array(layout.padding.iter().map(padding_value).collect()),
        ),
        (
            "diagnostics",
            Value::Array(layout.diagnostics.iter().map(diagnostic_value).collect()),
        ),
    ])
}

fn field_value(field: &FieldLayout) -> Value {
    let mut fields = BTreeMap::from([
        ("name".to_owned(), Value::String(field.name.clone())),
        ("type".to_owned(), Value::String(field.ty.clone())),
        ("offset".to_owned(), Value::Number(field.offset)),
        ("size".to_owned(), Value::Number(field.size)),
        ("count".to_owned(), Value::Number(field.count)),
        (
            "element_stride".to_owned(),
            Value::Number(field.element_stride),
        ),
        (
            "natural_alignment".to_owned(),
            Value::Number(field.natural_alignment),
        ),
        (
            "effective_alignment".to_owned(),
            Value::Number(field.effective_alignment),
        ),
    ]);
    if let Some(nested) = &field.nested {
        fields.insert("nested".to_owned(), layout_value(nested));
    }
    Value::Object(fields)
}

fn padding_value(range: &PaddingRange) -> Value {
    object([
        ("offset", Value::Number(range.offset)),
        ("size", Value::Number(range.size)),
        ("kind", Value::String(range.kind.clone())),
        ("repeat_count", optional_number(range.repeat_count)),
        ("stride", optional_number(range.stride)),
    ])
}

fn diagnostic_value(diagnostic: &Diagnostic) -> Value {
    object([
        ("code", Value::String(diagnostic.code.clone())),
        ("message", Value::String(diagnostic.message.clone())),
        ("record", optional_string(diagnostic.record.as_deref())),
        ("field", optional_string(diagnostic.field.as_deref())),
    ])
}

fn comparison_value(comparison: &ProfileComparison, schema: &Schema) -> Value {
    let left = schema.profiles.get(&comparison.left_profile);
    let right = schema.profiles.get(&comparison.right_profile);
    let endianness_changed =
        matches!((left, right), (Some(a), Some(b)) if a.endianness != b.endianness);
    object([
        (
            "left_profile",
            Value::String(comparison.left_profile.clone()),
        ),
        (
            "right_profile",
            Value::String(comparison.right_profile.clone()),
        ),
        ("endianness_changed", Value::Bool(endianness_changed)),
        (
            "differences",
            Value::Array(
                comparison
                    .differences
                    .iter()
                    .map(difference_value)
                    .collect(),
            ),
        ),
    ])
}

fn difference_value(difference: &FieldDifference) -> Value {
    object([
        ("path", Value::String(difference.path.clone())),
        ("kind", Value::String(difference.kind.clone())),
        ("left_offset", optional_number(difference.left_offset)),
        ("right_offset", optional_number(difference.right_offset)),
        ("left_size", optional_number(difference.left_size)),
        ("right_size", optional_number(difference.right_size)),
        ("left_alignment", optional_number(difference.left_alignment)),
        (
            "right_alignment",
            optional_number(difference.right_alignment),
        ),
    ])
}

fn endianness_value(endianness: Endianness) -> Value {
    Value::String(
        match endianness {
            Endianness::Little => "little",
            Endianness::Big => "big",
        }
        .to_owned(),
    )
}

fn optional_number(value: Option<u64>) -> Value {
    value.map(Value::Number).unwrap_or(Value::Null)
}

fn optional_string(value: Option<&str>) -> Value {
    value
        .map(|value| Value::String(value.to_owned()))
        .unwrap_or(Value::Null)
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}
