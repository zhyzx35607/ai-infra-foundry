use raft_log_compaction_planner::{plan, Scenario};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let format = if args.iter().any(|a| a == "--text") {
        "text"
    } else {
        "json"
    };
    let input = if let Some(i) = args.iter().position(|a| a == "--input") {
        let path = args.get(i + 1).ok_or("--input requires a path")?;
        fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        s
    };
    let scenario: Scenario = serde_json::from_str(&input).map_err(|e| e.to_string())?;
    let report = plan(&scenario)?;
    if format == "text" {
        println!("{}", report.concise());
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    }
    Ok(())
}
