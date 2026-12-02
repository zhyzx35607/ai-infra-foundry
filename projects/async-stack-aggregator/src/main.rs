use async_stack_aggregator::{aggregate, folded, Window};
use std::{
    env, fs,
    io::{self, Write},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("async-stack-aggregator: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let mut a = env::args().skip(1);
    let mode = a.next().ok_or_else(usage)?;
    if mode != "folded" && mode != "json" && mode != "report" {
        return Err(usage());
    }
    let input = a.next().ok_or_else(usage)?;
    let mut output = None;
    let mut window = Window::default();
    let mut top = usize::MAX;
    while let Some(k) = a.next() {
        match k.as_str() {
            "-o" | "--output" => output = Some(a.next().ok_or("--output needs a path")?),
            "--start" => {
                window.start = Some(
                    a.next()
                        .ok_or("--start needs timestamp")?
                        .parse()
                        .map_err(|_| "invalid --start")?,
                )
            }
            "--end" => {
                window.end = Some(
                    a.next()
                        .ok_or("--end needs timestamp")?
                        .parse()
                        .map_err(|_| "invalid --end")?,
                )
            }
            "--top" => {
                top = a
                    .next()
                    .ok_or("--top needs count")?
                    .parse()
                    .map_err(|_| "invalid --top")?
            }
            _ => return Err(format!("unknown option {k}")),
        }
    }
    if window.start.zip(window.end).is_some_and(|(s, e)| s > e) {
        return Err("--start must not exceed --end".into());
    }
    let f = fs::File::open(&input).map_err(|e| format!("open {input}: {e}"))?;
    let r = aggregate(io::BufReader::new(f), &window, top);
    for d in &r.diagnostics {
        eprintln!("line {}: {}", d.line, d.message)
    }
    let bytes = if mode == "folded" {
        folded(&r).into_bytes()
    } else {
        serde_json::to_vec_pretty(&r).map_err(|e| e.to_string())?
    };
    if let Some(p) = output {
        fs::write(&p, bytes).map_err(|e| format!("write {p}: {e}"))?
    } else {
        io::stdout().write_all(&bytes).map_err(|e| e.to_string())?;
        if mode != "folded" {
            println!()
        }
    }
    Ok(())
}
fn usage() -> String {
    "usage: async-stack-aggregator <folded|json|report> <samples.jsonl> [--start N] [--end N] [--top N] [-o FILE]\nJSONL record: {\"timestamp\":12,\"weight\":3,\"frames\":[\"root\",\"leaf\"]}; frame order is root to leaf; timestamps inclusive at window bounds.".into()
}
