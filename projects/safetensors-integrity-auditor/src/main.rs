use safetensors_integrity_auditor::{inspect_shard_index, inspect_sized, Limits};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::File;
use std::io::{Read, Write};
use std::process;

fn usage() -> ! {
    eprintln!("usage: safetensors-audit <file> [--max-header-bytes N] [--max-tensors N] [--max-metadata-bytes N] [--max-nesting N] [--shard-index FILE] [--summary | --pretty]");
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
    let mut summary = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pretty" => pretty = true,
            "--summary" => summary = true,
            "--max-header-bytes" => limits.max_header_bytes = number(args.next()),
            "--max-tensors" => limits.max_tensors = number(args.next()),
            "--max-metadata-bytes" => limits.max_metadata_bytes = number(args.next()),
            "--max-nesting" => limits.max_nesting = number(args.next()),
            "--shard-index" => shard_index = Some(args.next().unwrap_or_else(|| usage())),
            _ => usage(),
        }
    }
    let mut file = File::open(&path).unwrap_or_else(|error| {
        eprintln!("cannot read input: {error}");
        process::exit(2)
    });
    let file_size = file
        .metadata()
        .unwrap_or_else(|error| {
            eprintln!("cannot inspect input: {error}");
            process::exit(2)
        })
        .len();
    let mut prefix = [0u8; 8];
    let mut prefix_len = 0usize;
    while prefix_len < prefix.len() {
        match file.read(&mut prefix[prefix_len..]) {
            Ok(0) => break,
            Ok(read) => prefix_len += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                eprintln!("cannot read input: {error}");
                process::exit(2);
            }
        }
    }
    let mut bytes = prefix[..prefix_len].to_vec();
    if prefix_len == 8 {
        let declared = u64::from_le_bytes(prefix);
        if usize::try_from(declared).is_ok_and(|size| size <= limits.max_header_bytes) {
            if let Err(error) = file.take(declared).read_to_end(&mut bytes) {
                eprintln!("cannot read header: {error}");
                process::exit(2);
            }
        }
    }
    let report = inspect_sized(&bytes, file_size, Some(&path), limits);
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
    if summary {
        let report = output.get("report").expect("report is always present");
        let valid = report
            .get("valid")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let file_size = report
            .get("file_size")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let header_size = report
            .get("header_size")
            .and_then(serde_json::Value::as_u64)
            .map_or_else(|| "unknown".to_owned(), |size| size.to_string());
        let data_size = report
            .get("data_size")
            .and_then(serde_json::Value::as_u64)
            .map_or_else(|| "unknown".to_owned(), |size| size.to_string());
        let tensor_count = report
            .get("tensors")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        let diagnostics = report
            .get("diagnostics")
            .and_then(serde_json::Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        println!(
            "{}: {}; file_bytes={file_size}; header_bytes={header_size}; data_bytes={data_size}; tensors={tensor_count}; findings={}",
            path,
            if valid { "VALID" } else { "INVALID" },
            diagnostics.len()
        );
        for finding in diagnostics {
            let code = finding
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let offset = finding
                .get("byte_offset")
                .and_then(serde_json::Value::as_u64)
                .map_or_else(|| "unknown".to_owned(), |value| value.to_string());
            let tensor = finding
                .get("tensor")
                .and_then(serde_json::Value::as_str)
                .map_or_else(String::new, |name| format!(" tensor={name:?}"));
            let message = finding
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("integrity finding");
            println!("  {code} byte_offset={offset}{tensor}: {message}");
        }
        if let Some(shard) = output.get("shard_index") {
            let valid = shard
                .get("valid")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let findings = shard
                .get("diagnostics")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len);
            println!(
                "shard_index: {}; findings={findings}",
                if valid { "VALID" } else { "INVALID" }
            );
        }
    } else {
        let encoded = if pretty {
            serde_json::to_vec_pretty(&output)
        } else {
            serde_json::to_vec(&output)
        }
        .expect("report serialization");
        println!("{}", String::from_utf8(encoded).expect("JSON is UTF-8"));
        std::io::stdout().flush().ok();
    }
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
