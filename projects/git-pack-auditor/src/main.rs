use git_pack_auditor::{audit, Limits};
use std::fs::File;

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
            "usage: git-pack-auditor audit PACK [--index INDEX] [--root OBJECT_ID ...]".into(),
        );
    }
    let pack_path = args.get(2).ok_or("audit requires a pack path")?;
    let mut index_path = None;
    let mut roots = Vec::new();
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
            _ => return Err(format!("unknown argument {}", args[i]).into()),
        }
        i += 1;
    }
    let index = index_path.map(std::fs::read).transpose()?;
    let result = audit(
        File::open(pack_path)?,
        index.as_deref(),
        &roots,
        Limits::default(),
    )?;
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
