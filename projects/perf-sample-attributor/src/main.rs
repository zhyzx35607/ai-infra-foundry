use perf_sample_attributor::{analyze, parse_symbol_map, Options, SymbolMap};
use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
fn usage() {
    eprintln!("usage: perf-sample-attributor [--strict] [--symbols FILE] [TRACE.jsonl]");
}
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let (mut recover, mut symbols, mut trace) = (true, None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--strict" => recover = false,
            "--symbols" => symbols = args.next(),
            "-h" | "--help" => {
                usage();
                return Ok(());
            }
            _ if a.starts_with('-') => return Err(format!("unknown option: {a}")),
            _ if trace.is_none() => trace = Some(a),
            _ => return Err("only one trace may be supplied".into()),
        }
    }
    let sm = if let Some(p) = symbols {
        parse_symbol_map(BufReader::new(File::open(p).map_err(|e| e.to_string())?))?
    } else {
        SymbolMap::new()
    };
    let input: Box<dyn io::BufRead> = if let Some(p) = trace {
        Box::new(BufReader::new(File::open(p).map_err(|e| e.to_string())?))
    } else {
        Box::new(BufReader::new(io::stdin()))
    };
    let report = analyze(
        input,
        &sm,
        &Options {
            recover,
            ..Options::default()
        },
    );
    io::stdout()
        .write_all(report.folded_text().as_bytes())
        .map_err(|e| e.to_string())?;
    eprintln!("{}", report.diagnostics_json());
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
