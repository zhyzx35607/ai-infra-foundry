use git_pack_auditor::{HashAlgorithm, Limits};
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
    if args.get(1).map(String::as_str) == Some("--help")
        || args.get(1).map(String::as_str) == Some("help")
    {
        println!("usage: git-pack-auditor audit [PACK] --pack PACK --index INDEX [--hash sha1|sha256] [--root OBJECT_ID ...] [--roots-file PATH]");
        return Ok(());
    }
    if args.get(1).map(String::as_str) != Some("audit") {
        return Err("expected the audit subcommand. Use --help for usage".into());
    }
    let mut pack_path = None;
    let mut index_path = None;
    let mut roots = Vec::new();
    let mut roots_file = None;
    let mut hash_algorithm = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--pack" => {
                i += 1;
                pack_path = Some(args.get(i).ok_or("--pack requires a path")?.clone());
            }
            "--index" => {
                i += 1;
                index_path = Some(args.get(i).ok_or("--index requires a path")?.clone());
            }
            "--root" => {
                i += 1;
                roots.push(args.get(i).ok_or("--root requires an object ID")?.clone());
            }
            "--roots-file" | "--reachable" => {
                i += 1;
                roots_file = Some(args.get(i).ok_or("--roots-file requires a path")?.clone());
            }
            "--hash" => {
                i += 1;
                hash_algorithm = Some(HashAlgorithm::parse(
                    args.get(i).ok_or("--hash requires sha1 or sha256")?,
                )?);
            }
            value if !value.starts_with('-') && pack_path.is_none() => {
                pack_path = Some(value.to_owned());
            }
            _ => return Err(format!("unknown argument {}", args[i]).into()),
        }
        i += 1;
    }
    let pack_path = pack_path.ok_or("audit requires PACK or --pack PACK")?;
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
        BufReader::with_capacity(64 * 1024, File::open(path)?)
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
    let result = git_pack_auditor::audit_with_algorithm(
        pack,
        index.as_deref(),
        &roots,
        limits,
        hash_algorithm,
    );
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({
                    "ok": false,
                    "findings": [error.to_string()]
                })
            );
            return Err(error.into());
        }
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
