use image_filesystem_delta::{compare, inventory, ranked_changes, ScanOptions};
use std::env;
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let all: Vec<String> = env::args().skip(1).collect();
    let mut options = ScanOptions::default();
    let mut json = false;
    let mut roots = Vec::new();
    let mut index = 0;
    while index < all.len() {
        match all[index].as_str() {
            "--json" => {
                json = true;
                index += 1;
            }
            "--max-entries" | "--max-depth" | "--max-file-bytes" | "--max-total-bytes" => {
                let flag = all[index].clone();
                let value = all
                    .get(index + 1)
                    .ok_or("missing value for limit")?
                    .parse::<u64>()?;
                match flag.as_str() {
                    "--max-entries" => options.max_entries = value as usize,
                    "--max-depth" => options.max_depth = value as usize,
                    "--max-file-bytes" => options.max_file_bytes = value,
                    _ => options.max_total_bytes = value,
                }
                index += 2;
            }
            value if value.starts_with('-') => return Err(format!("unknown option {value}").into()),
            value => {
                roots.push(PathBuf::from(value));
                index += 1;
            }
        }
    }
    if roots.len() != 2 {
        return Err("expected exactly two filesystem roots".into());
    }
    let left = inventory(&roots[0], &options)?;
    let right = inventory(&roots[1], &options)?;
    let delta = compare(&left, &right);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"before":left,"after":right,"delta":delta})
            )?
        );
    } else {
        println!(
            "{} changes, +{} bytes, -{} bytes, net {} bytes",
            delta.changes.len(),
            delta.added_bytes,
            delta.removed_bytes,
            delta.net_bytes
        );
        for change in ranked_changes(&delta) {
            let kind = match change.kind {
                image_filesystem_delta::ChangeKind::Added => "added",
                image_filesystem_delta::ChangeKind::Removed => "removed",
                image_filesystem_delta::ChangeKind::Modified => "modified",
                image_filesystem_delta::ChangeKind::MetadataOnly => "metadata-only",
            };
            println!("{:>12}  {:<14} {}", change.size_delta, kind, change.path);
        }
        for (label, inventory) in [("before", &left), ("after", &right)] {
            for issue in &inventory.issues {
                eprintln!(
                    "{label}: {}: {} ({})",
                    issue.kind, issue.path, issue.message
                );
            }
        }
    }
    Ok(())
}
