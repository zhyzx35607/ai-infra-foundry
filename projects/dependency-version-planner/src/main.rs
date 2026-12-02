use std::io::{self, Read};
fn main() {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("read error: {e}");
        std::process::exit(2)
    }
    let result = std::panic::catch_unwind(|| {
        let request: dependency_version_planner::Request =
            serde_json::from_str(&input).map_err(|e| e.to_string())?;
        serde_json::to_string_pretty(&dependency_version_planner::solve(&request))
            .map_err(|e| e.to_string())
    });
    match result {
        Ok(Ok(output)) => println!("{output}"),
        Ok(Err(e)) => {
            eprintln!("invalid input: {e}");
            std::process::exit(2)
        }
        Err(_) => {
            eprintln!("planner failed");
            std::process::exit(2)
        }
    }
}
