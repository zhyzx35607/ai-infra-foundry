use otel_exemplar_correlator::{correlate_readers, Limits};
use std::io::{BufReader, Write};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut tolerance = 0u64;
    let mut limits = Limits::default();
    let (mut metric_path, mut trace_path) = (None, None);
    while let Some(arg) = args.next() {
        let value = |args: &mut std::iter::Skip<std::env::Args>| args.next().unwrap_or_default();
        match arg.as_str() {
            "--tolerance-nanos" => {
                tolerance = match value(&mut args).parse() {
                    Ok(v) => v,
                    Err(_) => {
                        eprintln!("invalid tolerance");
                        std::process::exit(2)
                    }
                }
            }
            "--max-line-bytes" => {
                limits.max_line_bytes = match value(&mut args).parse() {
                    Ok(v) => v,
                    Err(_) => {
                        eprintln!("invalid max line bytes");
                        std::process::exit(2)
                    }
                }
            }
            "--max-total-bytes" => {
                limits.max_total_bytes = match value(&mut args).parse() {
                    Ok(v) => v,
                    Err(_) => {
                        eprintln!("invalid max total bytes");
                        std::process::exit(2)
                    }
                }
            }
            "--max-records" => {
                limits.max_records = match value(&mut args).parse() {
                    Ok(v) => v,
                    Err(_) => {
                        eprintln!("invalid max records");
                        std::process::exit(2)
                    }
                }
            }
            "--max-exemplars" => {
                limits.max_exemplars = match value(&mut args).parse() {
                    Ok(v) => v,
                    Err(_) => {
                        eprintln!("invalid max exemplars");
                        std::process::exit(2)
                    }
                }
            }
            "--metrics" => metric_path = Some(value(&mut args)),
            "--traces" => trace_path = Some(value(&mut args)),
            _ => {
                eprintln!("unexpected argument {arg}");
                std::process::exit(2)
            }
        }
    }
    let metric_path = metric_path.unwrap_or_else(|| {
        eprintln!("--metrics is required");
        std::process::exit(2)
    });
    let trace_path = trace_path.unwrap_or_else(|| {
        eprintln!("--traces is required");
        std::process::exit(2)
    });
    let metrics = match std::fs::File::open(metric_path) {
        Ok(f) => BufReader::new(f),
        Err(e) => {
            eprintln!("cannot open metrics: {e}");
            std::process::exit(2)
        }
    };
    let traces = match std::fs::File::open(trace_path) {
        Ok(f) => BufReader::new(f),
        Err(e) => {
            eprintln!("cannot open traces: {e}");
            std::process::exit(2)
        }
    };
    match correlate_readers(metrics, traces, tolerance, limits) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serializes")
            );
        }
        Err(e) => {
            println!(
                "{}",
                serde_json::json!({"error":e.to_string(),"diagnostics":[],"coverage":{"exemplars":0}})
            );
            std::process::exit(1)
        }
    }
    let _ = std::io::stdout().flush();
}
