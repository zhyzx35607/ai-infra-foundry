use object_store_gc_planner::{
    parse_index, parse_manifest, parse_plan, plan, validate, Manifest, ObjectRecord,
};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::PathBuf;

type ParsedInputs = (Manifest, BTreeMap<String, ObjectRecord>, Vec<String>);

fn read_inputs(manifest_path: PathBuf, index_path: PathBuf) -> Result<ParsedInputs, String> {
    let manifest = parse_manifest(File::open(manifest_path).map_err(|e| e.to_string())?)?;
    let (records, malformed) = parse_index(BufReader::new(
        File::open(index_path).map_err(|e| e.to_string())?,
    ))?;
    Ok((manifest, records, malformed))
}

fn next_path(args: &mut impl Iterator<Item = std::ffi::OsString>) -> Result<PathBuf, String> {
    args.next()
        .map(PathBuf::from)
        .ok_or_else(|| "missing file argument".into())
}

fn write_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, value).map_err(|e| e.to_string())?;
    stdout.write_all(b"\n").map_err(|e| e.to_string())
}

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().and_then(|value| value.into_string().ok()).ok_or("usage: object-store-gc-planner plan MANIFEST.json OBJECTS.jsonl | validate PLAN.json MANIFEST.json OBJECTS.jsonl")?;
    match command.as_str() {
        "plan" => {
            let (manifest, records, malformed) =
                read_inputs(next_path(&mut args)?, next_path(&mut args)?)?;
            if args.next().is_some() {
                return Err("too many arguments".into());
            }
            let report = plan(&manifest, &records, malformed);
            write_json(&report)
        }
        "validate" => {
            let report = parse_plan(File::open(next_path(&mut args)?).map_err(|e| e.to_string())?)?;
            let (manifest, records, malformed) =
                read_inputs(next_path(&mut args)?, next_path(&mut args)?)?;
            if args.next().is_some() {
                return Err("too many arguments".into());
            }
            write_json(&validate(&report, &manifest, &records, &malformed))
        }
        _ => Err("command must be plan or validate".into()),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
