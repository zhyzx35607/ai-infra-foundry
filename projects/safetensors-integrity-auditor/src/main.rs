use safetensors_integrity_auditor::{inspect, inspect_shard_index, Limits};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::File;
use std::io::{Read, Write};
use std::process;

fn usage() -> ! {
    eprintln!("usage: safetensors-audit <file> [--max-header-bytes N] [--max-tensors N] [--max-nesting N] [--shard-index FILE] [--pretty]");
    process::exit(2)
}

fn number(value: Option<String>) -> usize {
    value
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| usage())
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else { usage() };
    let mut limits = Limits::default();
    let mut shard_index = None;
    let mut pretty = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pretty" => pretty = true,
            "--max-header-bytes" => limits.max_header_bytes = number(args.next()),
            "--max-tensors" => limits.max_tensors = number(args.next()),
            "--max-nesting" => limits.max_nesting = number(args.next()),
            "--shard-index" => shard_index = args.next(),
            _ => usage(),
        }
    }
    let file = File::open(&path).unwrap_or_else(|error| {
        eprintln!("cannot read input: {error}");
        process::exit(2)
    });
    let max_file = limits.max_header_bytes.saturating_add(8);
    let mut bytes = Vec::new();
    if let Err(error) = file
        .take(max_file.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
    {
        eprintln!("cannot read input: {error}");
        process::exit(2);
    }
    let too_large = bytes.len() > max_file;
    let mut report = inspect(&bytes, Some(&path), limits);
    if too_large && report.diagnostics.is_empty() {
        report.valid = false;
        report
            .diagnostics
            .push(safetensors_integrity_auditor::Diagnostic {
                code: "file_too_large",
                message: "file exceeds bounded read size".into(),
                file: Some(path.clone()),
                tensor: None,
                byte_offset: None,
            });
    }
    let mut output = serde_json::json!({ "report": report });
    if let Some(index_path) = shard_index {
        let index_file = File::open(&index_path).unwrap_or_else(|error| {
            eprintln!("cannot read shard index: {error}");
            process::exit(2)
        });
        let index_limit = limits.max_header_bytes.saturating_add(1);
        let mut index_bytes = Vec::new();
        if let Err(error) = index_file
            .take(index_limit as u64)
            .read_to_end(&mut index_bytes)
        {
            eprintln!("cannot read shard index: {error}");
            process::exit(2);
        }
        if index_bytes.len() > limits.max_header_bytes {
            eprintln!("shard index exceeds --max-header-bytes");
            process::exit(2);
        }
        let shard_contents = if let Some(report) = output.get("report") {
            report
                .get("tensors")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let tensor_names: BTreeSet<String> = shard_contents
            .iter()
            .filter_map(|tensor| {
                tensor
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        let mut shards = BTreeMap::new();
        if let Some(name) = std::path::Path::new(&path)
            .file_name()
            .and_then(|v| v.to_str())
        {
            shards.insert(name.to_owned(), tensor_names);
        }
        if let Ok(index) = serde_json::from_slice::<serde_json::Value>(&index_bytes) {
            if let Some(weight_map) = index
                .get("weight_map")
                .and_then(serde_json::Value::as_object)
            {
                for filename in weight_map.values().filter_map(serde_json::Value::as_str) {
                    shards.entry(filename.to_owned()).or_default();
                }
            }
        }
        let shard_report = inspect_shard_index(&index_bytes, &shards);
        if let Some(root) = output.as_object_mut() {
            root.insert(
                "shard_index".into(),
                serde_json::to_value(shard_report).expect("shard report serialization"),
            );
        }
    }
    let encoded = if pretty {
        serde_json::to_vec_pretty(&output)
    } else {
        serde_json::to_vec(&output)
    }
    .expect("report serialization");
    println!("{}", String::from_utf8(encoded).expect("JSON is UTF-8"));
    std::io::stdout().flush().ok();
    let failed = output
        .get("report")
        .and_then(|value| value.get("valid"))
        .and_then(serde_json::Value::as_bool)
        != Some(true)
        || output.get("shard_index").is_some_and(|value| {
            value.get("valid").and_then(serde_json::Value::as_bool) != Some(true)
        });
    if failed {
        process::exit(1);
    }
}
