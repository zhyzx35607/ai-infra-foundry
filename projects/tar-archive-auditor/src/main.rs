use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use tar_archive_auditor::{inspect, Limits};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut path = None;
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--archive" => path = Some(PathBuf::from(args.next().unwrap_or_else(|| missing(&arg)))),
            "--max-entries" => limits.max_entries = parse(args.next(), &arg),
            "--max-expanded-bytes" => limits.max_expanded_bytes = parse(args.next(), &arg),
            "--max-metadata-bytes" => limits.max_metadata_bytes = parse(args.next(), &arg),
            "--max-path-bytes" => limits.max_path_bytes = parse(args.next(), &arg),
            "--max-path-depth" => limits.max_path_depth = parse(args.next(), &arg),
            "--help" | "-h" => {
                println!("Usage: tar-archive-auditor --archive PATH [--max-entries N] [--max-expanded-bytes N] [--max-metadata-bytes N] [--max-path-bytes N] [--max-path-depth N]");
                return;
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("--archive is required");
        std::process::exit(2);
    };
    match File::open(path)
        .map(BufReader::new)
        .and_then(|input| inspect(input, &limits))
    {
        Ok(report) => {
            let invalid = !report.valid;
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serializes")
            );
            if invalid {
                std::process::exit(1);
            }
        }
        Err(error) => {
            let message = error.to_string();
            let code = if error.kind() == std::io::ErrorKind::UnexpectedEof {
                "truncated_archive"
            } else {
                "invalid_archive"
            };
            let report = serde_json::json!({"valid":false,"entries":[],"extraction_plan":[],"findings":[{"code":code,"path":null,"message":message}]});
            println!("{report}");
            std::process::exit(1);
        }
    }
}

fn parse<T: std::str::FromStr>(value: Option<String>, name: &str) -> T {
    value.and_then(|v| v.parse().ok()).unwrap_or_else(|| {
        eprintln!("missing or invalid value for {name}");
        std::process::exit(2)
    })
}
fn missing(name: &str) -> ! {
    eprintln!("missing value for {name}");
    std::process::exit(2)
}
