use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut input) { eprintln!("read error: {error}"); std::process::exit(2); }
    let result = serde_json::from_str::<container_mount_planner::Manifest>(&input)
        .map_err(|error| error.to_string())
        .and_then(container_mount_planner::plan)
        .and_then(|report| serde_json::to_string_pretty(&report).map_err(|error| error.to_string()));
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => { eprintln!("invalid manifest: {error}"); std::process::exit(2); }
    }
}
