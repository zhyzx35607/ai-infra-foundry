use clap::Parser;
use sql_migration_planner::{parse, plan};
use std::{
    fs,
    io::{self, Read},
};

#[derive(Parser)]
#[command(about = "Static SQL migration rollout planner")]
struct Args {
    /// Read SQL from this file. Reads stdin when omitted.
    file: Option<String>,
    /// Emit JSON diagnostics and plan.
    #[arg(long)]
    json: bool,
}

fn main() {
    let args = Args::parse();
    let sql = match args.file {
        Some(path) => fs::read_to_string(path).unwrap_or_else(|e| {
            eprintln!("input_error: {e}");
            std::process::exit(2)
        }),
        None => {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s).unwrap_or_else(|e| {
                eprintln!("input_error: {e}");
                std::process::exit(2)
            });
            s
        }
    };
    let statements = match parse(&sql) {
        Ok(s) => s,
        Err(diagnostics) => {
            if args.json {
                println!(
                    "{}",
                    serde_json::json!({"steps": [], "diagnostics": diagnostics})
                );
            } else {
                for d in diagnostics {
                    eprintln!(
                        "{}:{}: {}: {}",
                        d.location.line, d.location.column, d.code, d.message
                    );
                }
            }
            std::process::exit(1);
        }
    };
    let result = plan(&statements);
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("serializing planner result")
        );
    } else {
        for (i, step) in result.steps.iter().enumerate() {
            println!(
                "{}. [{} / {} lock] {:?} — {}",
                i + 1,
                step.phase,
                step.lock_risk,
                step.operation,
                step.reason
            );
        }
        for d in &result.diagnostics {
            eprintln!(
                "{}:{}: {}: {}",
                d.location.line, d.location.column, d.code, d.message
            );
        }
    }
    if !result.diagnostics.is_empty() {
        std::process::exit(1)
    }
}
