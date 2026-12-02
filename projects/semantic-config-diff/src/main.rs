use clap::{Parser, Subcommand};
use semantic_config_diff::{diff, parse_bounded_json, plan_migration, validate, Schema};
use std::{
    fs,
    io::{self, Read},
    process,
};

#[derive(Parser)]
#[command(about = "Schema-aware configuration validation, comparison, and migration planning")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Validate {
        #[arg(long)]
        schema: String,
        #[arg(long)]
        config: String,
    },
    Diff {
        #[arg(long)]
        schema: String,
        #[arg(long)]
        before: String,
        #[arg(long)]
        after: String,
    },
    Plan {
        #[arg(long)]
        from_schema: String,
        #[arg(long)]
        to_schema: String,
    },
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    let bytes = if path == "-" {
        let mut b = Vec::new();
        io::stdin()
            .take((semantic_config_diff::MAX_JSON_BYTES + 1) as u64)
            .read_to_end(&mut b)
            .map_err(|e| e.to_string())?;
        b
    } else {
        fs::read(path).map_err(|e| e.to_string())?
    };
    if bytes.len() > semantic_config_diff::MAX_JSON_BYTES {
        return Err(format!(
            "input exceeds {} byte limit",
            semantic_config_diff::MAX_JSON_BYTES
        ));
    }
    Ok(bytes)
}
fn json(path: &str) -> Result<serde_json::Value, String> {
    parse_bounded_json(&read(path)?)
}
fn schema(path: &str) -> Result<Schema, String> {
    serde_json::from_value(json(path)?).map_err(|e| format!("invalid schema: {e}"))
}
fn output<T: serde::Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).expect("serialize output")
    );
}

fn run() -> Result<(), String> {
    match Args::parse().command {
        Command::Validate {
            schema: s,
            config: c,
        } => {
            let s = schema(&s)?;
            let c = json(&c)?;
            let issues = validate(&s, &c);
            output(
                &serde_json::json!({"version":s.version,"valid":issues.is_empty(),"issues":issues}),
            );
            if issues.is_empty() {
                Ok(())
            } else {
                Err("configuration is invalid".into())
            }
        }
        Command::Diff {
            schema: s,
            before,
            after,
        } => {
            let d = diff(&schema(&s)?, &json(&before)?, &json(&after)?).map_err(|e| {
                serde_json::to_string(&e).unwrap_or_else(|_| "invalid configuration".into())
            })?;
            output(&d);
            Ok(())
        }
        Command::Plan {
            from_schema,
            to_schema,
        } => {
            let p = plan_migration(&schema(&from_schema)?, &schema(&to_schema)?)?;
            output(&p);
            Ok(())
        }
    }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(1);
    }
}
