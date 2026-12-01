use prompt_injection_scanner::Assembly;
use std::io::{self, BufRead};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut failed = false;
    let mut output_error = false;
    for (line_index, line) in io::stdin().lock().lines().enumerate() {
        let line = match line {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => line,
            Err(error) => {
                eprintln!("stdin line {}: {error}", line_index + 1);
                failed = true;
                continue;
            }
        };
        match serde_json::from_str::<Assembly>(&line) {
            Ok(assembly) => {
                let result = assembly.scan();
                failed |= !result.findings.is_empty();
                match serde_json::to_writer(io::stdout().lock(), &result) {
                    Ok(()) => println!(),
                    Err(error) => {
                        eprintln!("output error: {error}");
                        output_error = true;
                    }
                }
            }
            Err(error) => {
                eprintln!("stdin line {}: invalid assembly: {error}", line_index + 1);
                failed = true;
            }
        }
    }
    if output_error {
        ExitCode::FAILURE
    } else if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
