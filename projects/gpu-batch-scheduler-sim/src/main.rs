use gpu_batch_scheduler_sim::{simulate, Scenario};
use std::{
    env, fs,
    io::{self, Write},
    process,
};

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let command = args
        .next()
        .ok_or("usage: gpu-batch-scheduler-sim run|sweep [FILE]")?;
    let path = args.next();
    if args.next().is_some() {
        return Err("unexpected extra argument".into());
    }
    match command.as_str() {
        "run" => {
            let input = read(path.as_deref())?;
            let s: Scenario = serde_json::from_str(&input)?;
            let m = simulate(&s).map_err(io::Error::other)?;
            serde_json::to_writer(io::stdout().lock(), &m)?;
            println!();
        }
        "sweep" => {
            let input = read(path.as_deref())?;
            let mut out = io::BufWriter::new(io::stdout().lock());
            for (line_no, line) in input.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let s: Scenario =
                    serde_json::from_str(line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
                let m = simulate(&s).map_err(|e| format!("line {}: {e}", line_no + 1))?;
                serde_json::to_writer(&mut out, &m)?;
                writeln!(out)?;
            }
            out.flush()?;
        }
        _ => return Err(format!("unknown command {command:?}; expected run or sweep").into()),
    }
    Ok(())
}
fn read(path: Option<&str>) -> io::Result<String> {
    match path {
        Some(p) => fs::read_to_string(p),
        None => {
            let mut s = String::new();
            io::stdin().lock().read_to_string(&mut s)?;
            if s.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "expected JSON input",
                ));
            }
            Ok(s)
        }
    }
}
use std::io::Read;
