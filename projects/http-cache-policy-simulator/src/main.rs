use http_cache_policy_simulator::{run_scenario, Scenario};
use std::io::{self, Read};

fn main() {
    let result = (|| -> Result<(), String> {
        let mut input = String::new();
        io::stdin()
            .take(1_048_577)
            .read_to_string(&mut input)
            .map_err(|e| e.to_string())?;
        if input.len() > 1_048_576 {
            return Err("input exceeds 1048576 bytes".into());
        }
        let scenario: Scenario =
            serde_json::from_str(&input).map_err(|e| format!("invalid scenario: {e}"))?;
        let output =
            serde_json::to_string_pretty(&run_scenario(&scenario)).map_err(|e| e.to_string())?;
        println!("{output}");
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
