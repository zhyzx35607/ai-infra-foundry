use serde_json::{json, Value};
use std::fs;
use tool_schema_compiler::{Diagnostic, Plan};

enum Command {
    Compile(String),
    Validate(String, String),
}

fn usage() -> ! {
    eprintln!("usage: tool-schema compile <schema.json> | validate <schema.json> <arguments.json>");
    std::process::exit(2)
}

fn parse_command() -> Command {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next(), args.next(), args.next()) {
        (Some("compile"), Some(schema), None, None) => Command::Compile(schema),
        (Some("validate"), Some(schema), Some(arguments), None) => Command::Validate(schema, arguments),
        _ => usage(),
    }
}

fn read_json(path: &str) -> Result<Value, String> {
    let contents = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    serde_json::from_str(&contents).map_err(|error| format!("{path}: invalid JSON: {error}"))
}

fn emit(errors: &[Diagnostic]) { println!("{}", serde_json::to_string(errors).unwrap_or_else(|_| "[]".into())); }

fn main() {
    let command = parse_command();
    let schema_path = match &command { Command::Compile(schema) | Command::Validate(schema, _) => schema };
    let schema = match read_json(schema_path) { Ok(value) => value, Err(error) => { eprintln!("{error}"); std::process::exit(2); } };
    let plan = match Plan::compile(&schema) { Ok(plan) => plan, Err(errors) => { emit(&errors); std::process::exit(2); } };
    match command {
        Command::Compile(_) => println!("{}", json!({"compiled": true})),
        Command::Validate(_, args_path) => {
            let arguments = match read_json(&args_path) { Ok(value) => value, Err(error) => { eprintln!("{error}"); std::process::exit(2); } };
            let errors = plan.validate(&arguments);
            emit(&errors);
            if !errors.is_empty() { std::process::exit(1); }
        }
    }
}
