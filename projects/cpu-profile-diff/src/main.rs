use cpu_profile_diff::{compare, parse, Limits, Thresholds};
use std::{env, fs::File, io::BufReader, process};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let base = args.next().ok_or_else(usage)?;
    let candidate = args.next().ok_or_else(usage)?;
    let mut top = 20usize;
    let mut min_delta = 1u64;
    let mut min_relative = 0.0f64;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--top" => {
                top = args
                    .next()
                    .ok_or("--top requires a number")?
                    .parse()
                    .map_err(|_| "invalid --top")?
            }
            "--min-delta" => {
                min_delta = args
                    .next()
                    .ok_or("--min-delta requires a number")?
                    .parse()
                    .map_err(|_| "invalid --min-delta")?
            }
            "--min-relative" => {
                min_relative = args
                    .next()
                    .ok_or("--min-relative requires a number")?
                    .parse()
                    .map_err(|_| "invalid --min-relative")?
            }
            _ => return Err(format!("unknown option: {arg}\n{}", usage())),
        }
    }
    if !min_relative.is_finite() || min_relative < 0.0 {
        return Err("--min-relative must be finite and nonnegative".into());
    }
    let limits = Limits::default();
    let baseline = parse(
        BufReader::new(File::open(base).map_err(|e| e.to_string())?),
        &limits,
    )
    .map_err(|e| e.to_string())?;
    let cand = parse(
        BufReader::new(File::open(candidate).map_err(|e| e.to_string())?),
        &limits,
    )
    .map_err(|e| e.to_string())?;
    let mut comparison = compare(
        &baseline,
        &cand,
        &Thresholds {
            min_absolute_delta: min_delta,
            min_relative_delta: min_relative,
        },
    );
    comparison.regressions.truncate(top);
    let mut output = serde_json::to_value(comparison).map_err(|e| e.to_string())?;
    output["baseline_diagnostics"] =
        serde_json::to_value(baseline.diagnostics).map_err(|e| e.to_string())?;
    output["candidate_diagnostics"] =
        serde_json::to_value(cand.diagnostics).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn usage() -> String {
    "usage: cpu-profile-diff BASELINE.folded CANDIDATE.folded [--top N] [--min-delta N] [--min-relative R]".into()
}
fn main() {
    if let Err(e) = run() {
        eprintln!("cpu-profile-diff: {e}");
        process::exit(2);
    }
}
