use oci_layer_composition_analyzer::{analyze, Limits};
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oci-layer-composition-analyzer: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let mut layout: Option<PathBuf> = None;
    let mut limits = Limits::default();
    let mut compare: Option<(String, String)> = None;

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--layout" => {
                if layout.is_some() {
                    return Err("--layout may be specified only once".to_owned());
                }
                layout = Some(PathBuf::from(required_value(&mut arguments, "--layout")?));
            }
            "--max-metadata-bytes" => {
                limits.max_metadata_bytes = parse_limit(&mut arguments, "--max-metadata-bytes")?;
            }
            "--max-total-metadata-bytes" => {
                limits.max_total_metadata_bytes =
                    parse_limit(&mut arguments, "--max-total-metadata-bytes")?;
            }
            "--max-images" => {
                limits.max_images = parse_limit(&mut arguments, "--max-images")?;
            }
            "--max-layers" => {
                limits.max_layers = parse_limit(&mut arguments, "--max-layers")?;
            }
            "--max-index-depth" => {
                limits.max_index_depth = parse_limit(&mut arguments, "--max-index-depth")?;
            }
            "--compare" => {
                if compare.is_some() {
                    return Err("--compare may be specified only once".to_owned());
                }
                let from = required_value(&mut arguments, "--compare FROM")?;
                let to = required_value(&mut arguments, "--compare TO")?;
                compare = Some((from, to));
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            _ => return Err(format!("unknown option {argument:?}\n{}", usage())),
        }
    }

    let layout = layout.ok_or_else(|| usage().to_owned())?;
    let report = analyze(
        &layout,
        &limits,
        compare
            .as_ref()
            .map(|(from, to)| (from.as_str(), to.as_str())),
    )?;
    let output = serde_json::to_string_pretty(&report)
        .map_err(|error| format!("could not serialize report: {error}"))?;
    println!("{output}");
    Ok(())
}

fn required_value(
    arguments: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, String> {
    arguments
        .next()
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_limit<T: std::str::FromStr>(
    arguments: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<T, String> {
    let value = arguments
        .next()
        .ok_or_else(|| format!("{flag} needs a value"))?;
    value
        .parse()
        .map_err(|_| format!("{flag} expects a non-negative integer, got {value:?}"))
}

fn usage() -> &'static str {
    "usage: oci-layer-composition-analyzer --layout PATH [--max-metadata-bytes N] [--max-total-metadata-bytes N] [--max-images N] [--max-layers N] [--max-index-depth N] [--compare FROM TO]"
}
