use linker_symbol_auditor::Manifest;
use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

fn main() -> ExitCode {
    let path = env::args().nth(1);
    if env::args().len() > 2 {
        eprintln!("usage: linker-symbol-auditor [manifest.json] (reads stdin when omitted)");
        return ExitCode::from(2);
    }
    let input = match path {
        Some(p) => fs::read_to_string(p).unwrap_or_else(|e| {
            eprintln!("cannot read manifest: {e}");
            std::process::exit(2)
        }),
        None => {
            let mut s = String::new();
            if let Err(e) = io::stdin().read_to_string(&mut s) {
                eprintln!("cannot read stdin: {e}");
                return ExitCode::from(2);
            }
            s
        }
    };
    let manifest: Manifest = match serde_json::from_str(&input) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("invalid manifest: {e}");
            return ExitCode::from(2);
        }
    };
    let report = match manifest.analyze() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("invalid manifest: {e}");
            return ExitCode::from(2);
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serialization")
    );
    if report
        .diagnostics
        .iter()
        .any(|d| d.kind == "unresolved" || d.kind == "duplicate_strong")
    {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
