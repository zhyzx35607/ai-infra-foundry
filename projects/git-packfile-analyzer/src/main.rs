use git_packfile_analyzer::{build_fixture, inspect, FixtureEntry, FixtureKind, Limits};
use std::fs;
use std::io::{self, BufRead};

fn main() {
    if let Err(error) = run() {
        eprintln!("git-packfile-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("fixture") => {
            let output = args.get(2).ok_or("fixture requires output path")?;
            let entries = [
                FixtureEntry {
                    kind: FixtureKind::Blob,
                    data: b"base object".to_vec(),
                    base_offset: None,
                    base_id: None,
                },
                FixtureEntry {
                    kind: FixtureKind::RefDelta,
                    data: b"delta instructions".to_vec(),
                    base_offset: None,
                    base_id: Some([0x42; 20]),
                },
            ];
            fs::write(output, build_fixture(&entries))?;
            Ok(())
        }
        Some("inspect") => {
            let path = args.get(2).ok_or("inspect requires pack path")?;
            let pack = fs::File::open(path)?;
            let index = args.get(3).map(fs::read).transpose()?;
            let result = inspect(pack, index.as_deref(), Limits::default())?;
            println!("{}", serde_json::to_string(&result)?);
            Ok(())
        }
        Some("jsonl") => {
            for line in io::stdin().lock().lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let request: serde_json::Value = serde_json::from_str(&line)?;
                let path = request
                    .get("pack")
                    .and_then(|v| v.as_str())
                    .ok_or("JSONL record needs string field 'pack'")?;
                let index_path = request.get("index").and_then(|v| v.as_str());
                let pack = fs::File::open(path)?;
                let index = index_path.map(fs::read).transpose()?;
                match inspect(pack, index.as_deref(), Limits::default()) {
                    Ok(result) => println!("{}", serde_json::json!({"ok": true, "audit": result})),
                    Err(error) => println!(
                        "{}",
                        serde_json::json!({"ok": false, "error": error.to_string()})
                    ),
                }
            }
            Ok(())
        }
        _ => {
            Err("usage: git-packfile-analyzer inspect PACK [INDEX] | fixture OUTPUT | jsonl".into())
        }
    }
}
