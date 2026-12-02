use git_pack_index_inspector::{inspect, inspect_with_pack, lookup, Limits};
use std::fs::File;

fn main() {
    if let Err(error) = run() {
        eprintln!("git-pack-index-inspector: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let index_path = arguments.next().ok_or("usage: git-pack-index-inspector INDEX [--pack PACK] [--lookup OID] [--max-index-bytes N] [--max-pack-bytes N] [--max-objects N]")?;
    let mut pack_path = None;
    let mut requested_oid = None;
    let mut limits = Limits::default();
    while let Some(option) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("{option} requires a value"))?;
        match option.as_str() {
            "--pack" => pack_path = Some(value),
            "--lookup" => requested_oid = Some(value),
            "--max-index-bytes" => limits.max_index_bytes = value.parse()?,
            "--max-pack-bytes" => limits.max_pack_bytes = value.parse()?,
            "--max-objects" => limits.max_objects = value.parse()?,
            _ => return Err(format!("unknown option {option}").into()),
        }
    }
    let index_file = File::open(index_path)?;
    let summary = if let Some(path) = pack_path {
        inspect_with_pack(index_file, File::open(path)?, limits)?
    } else {
        inspect(index_file, limits)?
    };
    let output = if let Some(oid) = requested_oid {
        serde_json::json!({ "summary": &summary, "lookup": lookup(&summary, &oid)? })
    } else {
        serde_json::to_value(summary)?
    };
    println!("{}", serde_json::to_string(&output)?);
    Ok(())
}
