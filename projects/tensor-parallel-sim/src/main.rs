use std::{
    env, fs,
    io::{self, Read},
};
use tensor_parallel_sim::{sweep, Scenario, SweepFixture};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut input = None;
    let mut sweep_mode = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = Some(args.next().ok_or("--input requires a path")?),
            "--sweep" => sweep_mode = true,
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let source = if let Some(path) = input {
        fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        text
    };
    if sweep_mode {
        let fixture: SweepFixture = serde_json::from_str(&source).map_err(|e| e.to_string())?;
        for report in sweep(&fixture)? {
            println!(
                "{}",
                serde_json::to_string(&report).map_err(|e| e.to_string())?
            );
        }
    } else {
        let scenario: Scenario = serde_json::from_str(&source).map_err(|e| e.to_string())?;
        println!(
            "{}",
            serde_json::to_string_pretty(&scenario.simulate()?).map_err(|e| e.to_string())?
        );
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
