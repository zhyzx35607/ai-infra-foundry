use clap::Parser;
use serde_json::json;
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
};
use structured_fsm::CompiledSchema;

#[derive(Parser)]
#[command(about = "Compile a JSON Schema subset and inspect constrained JSON prefixes")]
struct Args {
    #[arg(long)]
    schema: PathBuf,
    #[arg(long)]
    input: Option<PathBuf>,
}

fn main() {
    let args = Args::parse();
    let result = run(args);
    match result {
        Ok(value) => println!("{}", value),
        Err(error) => {
            println!("{}", json!({"status":"error","diagnostic":error}));
            std::process::exit(1);
        }
    }
}

fn run(args: Args) -> Result<serde_json::Value, String> {
    let schema_text =
        fs::read_to_string(args.schema).map_err(|e| format!("cannot read schema: {e}"))?;
    let schema = CompiledSchema::from_json(&schema_text)
        .map_err(|e| format!("schema compilation failed: {e}"))?;
    let mut input = Vec::new();
    match args.input {
        Some(path) => input = fs::read(path).map_err(|e| format!("cannot read input: {e}"))?,
        None => {
            io::stdin()
                .read_to_end(&mut input)
                .map_err(|e| format!("cannot read stdin: {e}"))?;
        }
    }
    match schema.validate(&input) {
        Ok(()) => Ok(json!({"status":"complete","valid":true})),
        Err(diagnostic) if diagnostic.message == "incomplete JSON value" => Ok(
            json!({"status":"valid_prefix","valid":null,"offset":diagnostic.offset,"diagnostic":diagnostic.message}),
        ),
        Err(diagnostic) => Ok(
            json!({"status":"invalid","valid":false,"offset":diagnostic.offset,"diagnostic":diagnostic.message}),
        ),
    }
}
