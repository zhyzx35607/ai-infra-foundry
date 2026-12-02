use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut input) {
        eprintln!("read error: {error}");
        std::process::exit(2);
    }
    let result = serde_json::from_str::<incremental_build_planner::Request>(&input)
        .map_err(|error| error.to_string())
        .and_then(|request| {
            incremental_build_planner::plan(&request)
                .map_err(|error| error.to_string())
                .and_then(|output| serde_json::to_string_pretty(&output).map_err(|e| e.to_string()))
        });
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("planning error: {error}");
            std::process::exit(2);
        }
    }
}
