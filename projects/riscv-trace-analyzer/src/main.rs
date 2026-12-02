use riscv_trace_analyzer::{analyze, Config, Xlen};
use std::io::{self, BufReader};
fn main() {
    if let Err(e) = run() {
        eprintln!("riscv-trace-analyzer: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let mut cfg = Config::default();
    let mut input = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--xlen" => {
                cfg.xlen = match args.next().as_deref() {
                    Some("32") => Xlen::X32,
                    Some("64") => Xlen::X64,
                    _ => return Err("--xlen expects 32 or 64".into()),
                }
            }
            "--pipeline-depth" => cfg.pipeline_depth = parse(&mut args, &a)?,
            "--branch-penalty" => cfg.branch_penalty = parse(&mut args, &a)?,
            "--load-use-stalls" => cfg.load_use_stalls = parse(&mut args, &a)?,
            "--max-line-bytes" => cfg.max_line_bytes = parse_usize(&mut args, &a)?,
            "--max-instructions" => cfg.max_instructions = parse_usize(&mut args, &a)?,
            "--max-diagnostics" => cfg.max_diagnostics = parse_usize(&mut args, &a)?,
            "-h" | "--help" => {
                println!("Usage: riscv-trace-analyzer [--xlen 32|64] [--pipeline-depth N] [--branch-penalty N] [--load-use-stalls N] [FILE]\nReads JSONL records {{\"pc\": number, \"word\": integer-or-hex-string}} from FILE or stdin.");
                return Ok(());
            }
            v if v.starts_with('-') => return Err(format!("unknown option {v}")),
            v if input.is_none() => input = Some(v.to_owned()),
            v => return Err(format!("unexpected argument {v}")),
        }
    }
    let r: Box<dyn io::BufRead> = if let Some(p) = input {
        Box::new(BufReader::new(
            std::fs::File::open(p).map_err(|e| e.to_string())?,
        ))
    } else {
        Box::new(BufReader::new(io::stdin()))
    };
    let report = analyze(r, &cfg);
    serde_json::to_writer(io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
fn parse(a: &mut impl Iterator<Item = String>, name: &str) -> Result<u32, String> {
    a.next()
        .ok_or_else(|| format!("{name} requires a value"))?
        .parse()
        .map_err(|_| format!("invalid value for {name}"))
}

fn parse_usize(a: &mut impl Iterator<Item = String>, name: &str) -> Result<usize, String> {
    a.next()
        .ok_or_else(|| format!("{name} requires a value"))?
        .parse()
        .map_err(|_| format!("invalid value for {name}"))
}
