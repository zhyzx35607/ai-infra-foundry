use parquet_schema_evolution::{compare, matrix, parse_schema, Schema, MAX_INPUT_BYTES};
use std::{env, fs, process::ExitCode};

const MAX_MATRIX_SCHEMAS: usize = 32;

fn read(path: &str) -> Result<Schema, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("{path}: {e}"))?;
    if metadata.len() as usize > MAX_INPUT_BYTES {
        return Err(format!("{path}: input exceeds {MAX_INPUT_BYTES} bytes"));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    parse_schema(&text).map_err(|e| format!("{path}: {e}"))
}

fn run() -> Result<bool, String> {
    let mut args = env::args().skip(1);
    let mode = args.next().ok_or_else(|| {
        "usage: parquet-schema-evolution compare OLD.json NEW.json | matrix VERSION.json..."
            .to_string()
    })?;
    let output = match mode.as_str() {
        "compare" => {
            let old = args.next().ok_or("compare requires an old schema path")?;
            let new = args.next().ok_or("compare requires a new schema path")?;
            if args.next().is_some() {
                return Err("compare accepts exactly two schema paths".into());
            }
            serde_json::to_string_pretty(&compare(&read(&old)?, &read(&new)?))
                .map_err(|e| e.to_string())?
        }
        "matrix" => {
            let paths: Vec<String> = args.collect();
            if paths.len() < 2 {
                return Err("matrix requires at least two schema paths".into());
            }
            if paths.len() > MAX_MATRIX_SCHEMAS {
                return Err(format!(
                    "matrix accepts at most {MAX_MATRIX_SCHEMAS} schemas"
                ));
            }
            let schemas = paths
                .iter()
                .map(|p| read(p))
                .collect::<Result<Vec<_>, _>>()?;
            let mut versions = schemas
                .iter()
                .map(|s| s.version.as_str())
                .collect::<Vec<_>>();
            versions.sort_unstable();
            if versions.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err("matrix schema version labels must be unique".into());
            }
            serde_json::to_string_pretty(&matrix(&schemas)).map_err(|e| e.to_string())?
        }
        _ => return Err(format!("unknown mode '{mode}'; expected compare or matrix")),
    };
    let compatible = if mode == "compare" {
        serde_json::from_str::<parquet_schema_evolution::Report>(&output)
            .map_err(|e| e.to_string())?
            .compatible
    } else {
        serde_json::from_str::<parquet_schema_evolution::Matrix>(&output)
            .map_err(|e| e.to_string())?
            .comparisons
            .iter()
            .all(|r| r.compatible)
    };
    println!("{output}");
    Ok(compatible)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("parquet-schema-evolution: {error}");
            ExitCode::from(2)
        }
    }
}
