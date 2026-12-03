use git_pack_auditor::{audit, Limits};
use std::fs::File;
use std::io::BufReader;
use std::io::Read;

fn main() {
    if let Err(error) = run() {
        eprintln!("git-pack-auditor: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("audit") {
        return Err(
            "usage: git-pack-auditor audit PACK [--index INDEX] [--root OBJECT_ID ...] [--roots-file PATH]".into(),
        );
    }
    let pack_path = args.get(2).ok_or("audit requires a pack path")?;
    let mut index_path = None;
    let mut roots = Vec::new();
    let mut roots_file = None;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--index" => {
                i += 1;
                index_path = Some(args.get(i).ok_or("--index requires a path")?.clone());
            }
            "--root" => {
                i += 1;
                roots.push(args.get(i).ok_or("--root requires an object ID")?.clone());
            }
            "--roots-file" => {
                i += 1;
                roots_file = Some(args.get(i).ok_or("--roots-file requires a path")?.clone());
            }
            _ => return Err(format!("unknown argument {}", args[i]).into()),
        }
        i += 1;
    }
    if let Some(path) = roots_file {
        let mut manifest = String::new();
        BufReader::with_capacity(64 * 1024, File::open(path)?)
            .take(128 * 1024 * 1024 + 1)
            .read_to_string(&mut manifest)?;
        if manifest.len() > 128 * 1024 * 1024 {
            return Err("root manifest exceeds 128 MiB limit".into());
        }
        for line in manifest.lines() {
            let id = line.trim();
            if !id.is_empty() {
                roots.push(id.to_owned());
                if roots.len() > Limits::default().max_objects as usize {
                    return Err("root manifest exceeds object-count limit".into());
                }
            }
        }
    }
    let limits = Limits::default();
    let index = if let Some(path) = index_path {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(limits.max_index_bytes.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limits.max_index_bytes {
            return Err("index exceeds max_index_bytes".into());
        }
        Some(bytes)
    } else {
        None
    };
    let pack = BufReader::with_capacity(64 * 1024, File::open(pack_path)?);
    let result = audit(pack, index.as_deref(), &roots, limits)?;
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
