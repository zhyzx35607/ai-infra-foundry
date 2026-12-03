use std::{fs, path::PathBuf, process::ExitCode};
use wasm_component_fuel_attributor::{analyze, CostModel, Limits};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<(), (u8, String)> {
    let mut arguments = std::env::args().skip(1);
    let mut module = None;
    let mut costs = None;
    let mut pretty = false;

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--costs" => {
                let path = arguments
                    .next()
                    .ok_or_else(|| (2, "missing path after --costs".to_owned()))?;
                costs = Some(PathBuf::from(path));
            }
            "--pretty" => pretty = true,
            "-h" | "--help" => {
                println!(
                    "Usage: wasm-component-fuel-attributor MODULE.wasm [--costs MODEL.json] [--pretty]\nAnalyze a WebAssembly core module and attribute configured costs to exported functions."
                );
                return Ok(());
            }
            _ if argument.starts_with('-') => {
                return Err((2, format!("unknown option {argument}")));
            }
            _ if module.is_none() => module = Some(PathBuf::from(argument)),
            _ => return Err((2, "unexpected extra positional argument".into())),
        }
    }

    let module = module.ok_or_else(|| {
        (
            2,
            "usage: wasm-component-fuel-attributor MODULE.wasm [--costs MODEL.json] [--pretty]"
                .to_owned(),
        )
    })?;
    let bytes = fs::read(&module).map_err(|error| (2, format!("cannot read module: {error}")))?;
    let model = match costs {
        Some(path) => {
            let contents =
                fs::read(path).map_err(|error| (2, format!("cannot read cost model: {error}")))?;
            serde_json::from_slice::<CostModel>(&contents)
                .map_err(|error| (2, format!("invalid cost model JSON: {error}")))?
        }
        None => CostModel::default(),
    };

    let report = analyze(&bytes, &model, &Limits::default())
        .map_err(|error| (1, format!("analysis error: {error}")))?;
    let result = if pretty {
        serde_json::to_string_pretty(&report)
    } else {
        serde_json::to_string(&report)
    }
    .map_err(|error| (1, format!("cannot encode report: {error}")))?;
    println!("{result}");
    Ok(())
}
