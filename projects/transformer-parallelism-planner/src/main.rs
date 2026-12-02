use std::{
    env, fs,
    io::{self, Read},
};
use transformer_parallelism_planner::{model::Input, plan};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() > 1 {
        return Err("usage: planner [input.json]".into());
    }
    let source = if let Some(path) = args.first() {
        fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?
    } else {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        s
    };
    let input: Input =
        serde_json::from_str(&source).map_err(|e| format!("invalid input JSON: {e}"))?;
    let results = plan(&input)?;
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({"results":results})).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("planner: {e}");
        std::process::exit(2);
    }
}
