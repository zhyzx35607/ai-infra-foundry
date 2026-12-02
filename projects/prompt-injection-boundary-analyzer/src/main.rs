use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let input = match args.next().as_deref() {
        Some("--help") | Some("-h") => {
            println!("Usage: prompt-injection-boundary-analyzer [FILE|-]\nReads prompt-assembly IR JSON and writes deterministic findings JSON to stdout.");
            return ExitCode::SUCCESS;
        }
        Some(path) if args.next().is_none() => {
            if path == "-" {
                let mut text = String::new();
                if let Err(error) = io::stdin().read_to_string(&mut text) {
                    eprintln!("error: {error}");
                    return ExitCode::FAILURE;
                }
                text
            } else {
                match fs::read_to_string(path) {
                    Ok(text) => text,
                    Err(error) => {
                        eprintln!("error: {error}");
                        return ExitCode::FAILURE;
                    }
                }
            }
        }
        _ => {
            eprintln!("usage: prompt-injection-boundary-analyzer [FILE|-]");
            return ExitCode::FAILURE;
        }
    };
    match prompt_injection_boundary_analyzer::analyze_to_json(&input) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
