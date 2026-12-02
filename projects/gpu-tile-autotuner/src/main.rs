use gpu_tile_autotuner::parse_and_search;
use std::{
    env, fs,
    io::{self, Read},
};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 1 {
        return Err("usage: gpu-tile-autotuner INPUT.json (use - for stdin)".into());
    }
    let input = if args[0] == "-" {
        let mut value = String::new();
        io::stdin()
            .take(1_048_577)
            .read_to_string(&mut value)
            .map_err(|e| e.to_string())?;
        value
    } else {
        let metadata = fs::metadata(&args[0]).map_err(|e| format!("cannot inspect input: {e}"))?;
        if metadata.len() > 1_048_576 {
            return Err("input exceeds 1048576 bytes".into());
        }
        fs::read_to_string(&args[0]).map_err(|e| format!("cannot read input: {e}"))?
    };
    let report = parse_and_search(&input)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
