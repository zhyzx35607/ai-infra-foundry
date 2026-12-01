use jsonpath_engine::{Limits, Query};
use serde_json::{Map, Value};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

struct Options {
    expression: String,
    path: String,
    jsonl: bool,
    projection: Vec<String>,
}

fn parse_args() -> Result<Options, String> {
    let mut args = env::args().skip(1);
    let expression = args.next().ok_or_else(usage)?;
    let path = args.next().ok_or_else(usage)?;
    let mut jsonl = false;
    let mut projection = Vec::new();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--jsonl" if !jsonl => jsonl = true,
            "--project" if projection.is_empty() => {
                let fields = args
                    .next()
                    .ok_or("--project requires a comma-separated field list")?;
                projection = fields.split(',').map(str::to_owned).collect();
                if projection.iter().any(|field| field.is_empty()) {
                    return Err("projection fields must be non-empty".into());
                }
            }
            _ => {
                return Err(format!(
                    "unexpected or duplicate argument: {argument}\n{}",
                    usage()
                ))
            }
        }
    }
    Ok(Options {
        expression,
        path,
        jsonl,
        projection,
    })
}

fn usage() -> String {
    "usage: jsonpath EXPRESSION FILE [--jsonl] [--project field[,field...]]".into()
}

fn run() -> Result<(), String> {
    let options = parse_args()?;
    let query = Query::compile(&options.expression, Limits::default())
        .map_err(|diagnostic| diagnostic.to_string())?;
    let mut input = String::new();
    if options.path == "-" {
        io::stdin()
            .read_to_string(&mut input)
            .map_err(|error| error.to_string())?;
    } else {
        input = fs::read_to_string(&options.path).map_err(|error| error.to_string())?;
    }

    if options.jsonl {
        for (line_number, line) in input.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let document: Value = serde_json::from_str(line)
                .map_err(|error| format!("JSONL line {}: {error}", line_number + 1))?;
            emit(&query, &document, &options.projection)?;
        }
    } else {
        let document: Value = serde_json::from_str(&input).map_err(|error| error.to_string())?;
        emit(&query, &document, &options.projection)?;
    }
    Ok(())
}

fn emit(query: &Query, document: &Value, projection: &[String]) -> Result<(), String> {
    for matched in query
        .evaluate(document)
        .map_err(|diagnostic| diagnostic.to_string())?
    {
        let output = if projection.is_empty() {
            matched.clone()
        } else {
            project(matched, projection)
        };
        println!(
            "{}",
            serde_json::to_string(&output).map_err(|error| error.to_string())?
        );
    }
    Ok(())
}

fn project(value: &Value, fields: &[String]) -> Value {
    let mut result = Map::new();
    if let Value::Object(object) = value {
        for field in fields {
            if let Some(value) = object.get(field) {
                result.insert(field.clone(), value.clone());
            }
        }
    }
    Value::Object(result)
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_keeps_requested_existing_fields() {
        let source: Value = serde_json::from_str(r#"{"id":7,"name":"Ada","hidden":true}"#).unwrap();
        assert_eq!(
            project(&source, &["name".into(), "missing".into()]),
            serde_json::json!({"name":"Ada"})
        );
    }
}
