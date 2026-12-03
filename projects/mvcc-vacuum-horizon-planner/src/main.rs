use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn main() {
    let args: Vec<String> = env::args().collect();
    let result = (|| -> Result<(), String> {
        let text = if let Some(path) = args.get(1) {
            fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?
        } else {
            let mut text = String::new();
            io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| format!("cannot read stdin: {e}"))?;
            text
        };
        let report = mvcc_vacuum_horizon_planner::parse_and_plan(&text)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
