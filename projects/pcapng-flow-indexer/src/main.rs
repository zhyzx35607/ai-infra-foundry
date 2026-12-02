use pcapng_flow_indexer::{capture_json, read_capture, Limits};
use std::{env, fs::File, process::ExitCode};
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut path = None;
    let mut limits = Limits::default();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--max-block" => {
                limits.max_block_bytes = args
                    .next()
                    .ok_or("missing --max-block value")?
                    .parse()
                    .map_err(|_| "invalid --max-block")?
            }
            "--max-packets" => {
                limits.max_packets = args
                    .next()
                    .ok_or("missing --max-packets value")?
                    .parse()
                    .map_err(|_| "invalid --max-packets")?
            }
            "--max-flows" => {
                limits.max_flows = args
                    .next()
                    .ok_or("missing --max-flows value")?
                    .parse()
                    .map_err(|_| "invalid --max-flows")?
            }
            "-h" | "--help" => {
                println!("usage: pcapng-flow-indexer [--max-block bytes] [--max-packets n] [--max-flows n] <capture.pcapng>");
                return Ok(());
            }
            _ if path.is_none() => path = Some(a),
            _ => return Err(format!("unexpected argument: {a}")),
        }
    }
    let path = path.ok_or("capture path required")?;
    let c = read_capture(File::open(path).map_err(|e| e.to_string())?, limits)
        .map_err(|e| e.to_string())?;
    println!("{}", capture_json(&c));
    if !c.diagnostics.is_empty() || c.truncated || c.limit_reached {
        return Err("capture completed with diagnostics or resource limit".into());
    }
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pcapng-flow-indexer: {e}");
            ExitCode::FAILURE
        }
    }
}
