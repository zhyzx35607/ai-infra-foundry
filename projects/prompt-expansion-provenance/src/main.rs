use clap::{Parser, ValueEnum};
use prompt_expansion_provenance::{expand, InputOrigin, Limits};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    process,
};

const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, ValueEnum)]
enum OutputFormat {
    Json,
    Annotated,
}

#[derive(Debug, Parser)]
#[command(
    name = "prompt-provenance",
    about = "Expand bounded prompt templates and report byte-level provenance"
)]
struct Args {
    /// Main template file; use - to read it from stdin.
    #[arg(long)]
    template: String,
    /// JSON object containing template variables; use - to read it from stdin.
    #[arg(long)]
    data: String,
    /// Include as NAME=FILE. May be repeated.
    #[arg(long = "include", value_name = "NAME=FILE")]
    includes: Vec<String>,
    /// Optional JSON map from variable paths to explicit input origins.
    #[arg(long)]
    origins: Option<String>,
    /// Entry template name used for the --template file.
    #[arg(long, default_value = "main")]
    entry: String,
    /// Output representation.
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
    /// Maximum expanded output size in UTF-8 bytes.
    #[arg(long, default_value_t = 1_048_576)]
    max_output_bytes: usize,
}

fn read_bytes(path: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    if path == "-" {
        io::stdin()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read stdin: {error}"))?;
    } else {
        let file = fs::File::open(path).map_err(|error| format!("cannot read {path}: {error}"))?;
        file.take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {path}: {error}"))?;
    }
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "{path} exceeds the {MAX_INPUT_BYTES}-byte input limit"
        ));
    }
    Ok(bytes)
}

fn read_text(path: &str) -> Result<String, String> {
    String::from_utf8(read_bytes(path)?)
        .map_err(|error| format!("{path} is not valid UTF-8: {error}"))
}

fn read_json(path: &str) -> Result<serde_json::Value, String> {
    serde_json::from_slice(&read_bytes(path)?)
        .map_err(|error| format!("invalid JSON in {path}: {error}"))
}

fn parse_include(argument: &str) -> Result<(String, String), String> {
    let (name, path) = argument
        .split_once('=')
        .ok_or_else(|| format!("include must have the form NAME=FILE: {argument}"))?;
    if name.is_empty() || path.is_empty() {
        return Err(format!(
            "include must have a non-empty name and file: {argument}"
        ));
    }
    Ok((name.to_owned(), path.to_owned()))
}

fn run() -> Result<(), String> {
    let args = Args::parse();
    if args.entry.is_empty() {
        return Err("entry template name must not be empty".into());
    }

    let mut templates = BTreeMap::new();
    templates.insert(args.entry.clone(), read_text(&args.template)?);
    for include_arg in &args.includes {
        let (name, path) = parse_include(include_arg)?;
        if name == args.entry {
            return Err(format!(
                "include name {name:?} duplicates the entry template"
            ));
        }
        if templates.contains_key(&name) {
            return Err(format!("include name {name:?} was supplied more than once"));
        }
        templates.insert(name, read_text(&path)?);
    }

    let variables = read_json(&args.data)?;
    if !variables.is_object() {
        return Err("data JSON must be an object".into());
    }
    let origins: BTreeMap<String, InputOrigin> = match args.origins {
        Some(path) => serde_json::from_value(read_json(&path)?)
            .map_err(|error| format!("invalid origins JSON: {error}"))?,
        None => BTreeMap::new(),
    };

    let limits = Limits {
        max_output_bytes: args.max_output_bytes,
        ..Limits::default()
    };
    let result = expand(&templates, &args.entry, &variables, &origins, limits)
        .map_err(|error| error.to_string())?;

    match args.format {
        OutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&result).map_err(|error| error.to_string())?
        ),
        OutputFormat::Annotated => print_annotated(&result)?,
    }
    Ok(())
}

fn print_annotated(result: &prompt_expansion_provenance::Expansion) -> Result<(), String> {
    let serialized = serde_json::to_value(result).map_err(|error| error.to_string())?;
    let segments = serialized
        .get("segments")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "engine returned an invalid segment list".to_owned())?;
    let stdout = io::stdout();
    let mut output = io::BufWriter::new(stdout.lock());
    if let Some(diagnostics) = serialized
        .get("diagnostics")
        .and_then(serde_json::Value::as_array)
    {
        for diagnostic in diagnostics {
            let kind = diagnostic
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("diagnostic");
            let message = diagnostic
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let encoded_message =
                serde_json::to_string(message).map_err(|error| error.to_string())?;
            let location = diagnostic.get("template").filter(|value| !value.is_null());
            let location_text = location
                .map(|value| {
                    let template = value
                        .get("template")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("?");
                    let line = value
                        .get("line")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let column = value
                        .get("column")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    format!("{template}:{line}:{column}")
                })
                .unwrap_or_else(|| "-".to_owned());
            writeln!(
                output,
                "# diagnostic {kind} at {location_text} {encoded_message}"
            )
            .map_err(|error| format!("cannot write output: {error}"))?;
        }
    }
    for segment in segments {
        let byte_range = segment.get("output").unwrap_or(&serde_json::Value::Null);
        let start = byte_range
            .get("start")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let end = byte_range
            .get("end")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let location = segment.get("template").unwrap_or(&serde_json::Value::Null);
        let template = location
            .get("template")
            .or_else(|| location.get("name"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?");
        let line = location
            .get("line")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let column = location
            .get("column")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let input = segment.get("input").filter(|value| !value.is_null());
        let input_label = input
            .map(format_input)
            .unwrap_or_else(|| "template".to_owned());
        let transformations = segment
            .get("transformations")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let annotations = segment
            .get("annotations")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let text = segment_text(result, start as usize, end as usize);
        let encoded_text = serde_json::to_string(text).map_err(|error| error.to_string())?;
        writeln!(
            output,
            "{start}..{end} {template}:{line}:{column} origin={input_label} transforms={transformations} annotations={annotations} {encoded_text}"
        )
        .map_err(|error| format!("cannot write output: {error}"))?;
    }
    output
        .flush()
        .map_err(|error| format!("cannot write output: {error}"))
}

fn format_input(input: &serde_json::Value) -> String {
    let source = input
        .get("source")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("?");
    let pointer = input
        .get("pointer")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    format!("{source}{pointer}")
}

fn segment_text(result: &prompt_expansion_provenance::Expansion, start: usize, end: usize) -> &str {
    if start <= end && result.output.is_char_boundary(start) && result.output.is_char_boundary(end)
    {
        result.output.get(start..end).unwrap_or("")
    } else {
        ""
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
