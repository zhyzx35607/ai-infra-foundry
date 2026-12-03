use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;
use tar_archive_auditor::{inspect, Limits};

const USAGE: &str = "Usage: tar-archive-auditor [--archive] PATH [OPTIONS]\n\
       tar-archive-auditor - [OPTIONS]\n\
\n\
Inspect a TAR archive without extracting or writing its contents. Use '-' to read stdin.\n\
Options:\n\
  --max-entries N           Maximum number of archive entries\n\
  --max-archive-bytes N     Maximum bytes consumed from the archive stream\n\
  --max-expanded-bytes N    Maximum total regular-file size\n\
  --max-metadata-bytes N    Maximum extension metadata size\n\
  --max-path-bytes N        Maximum normalized path length in bytes\n\
  --max-path-depth N        Maximum normalized path depth\n\
  -h, --help                Show this help";

fn main() {
    let (archive, limits) = match parse_args(std::env::args().skip(1)) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            println!("{USAGE}");
            return;
        }
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            std::process::exit(1);
        }
    };

    let status = if archive.as_os_str() == "-" {
        inspect_and_print(io::stdin().lock(), limits)
    } else {
        match File::open(&archive) {
            Ok(file) => inspect_and_print(BufReader::new(file), limits),
            Err(error) => {
                print_error("input_error", &error);
                1
            }
        }
    };
    std::process::exit(status);
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<(PathBuf, Limits)>, String> {
    let mut args = args.into_iter();
    let mut archive = None;
    let mut limits = Limits::default();
    let mut help = false;

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            help = true;
            continue;
        }

        if arg == "--archive" {
            let value = args
                .next()
                .ok_or_else(|| "missing value for --archive".to_owned())?;
            set_archive(&mut archive, value)?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--archive=") {
            set_archive(&mut archive, value.to_owned())?;
            continue;
        }

        let (option, inline_value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(name, value)| (name, Some(value)));
        match option {
            "--max-entries" => limits.max_entries = parse_limit(option, inline_value, &mut args)?,
            "--max-archive-bytes" => {
                limits.max_archive_bytes = parse_limit(option, inline_value, &mut args)?
            }
            "--max-expanded-bytes" => {
                limits.max_expanded_bytes = parse_limit(option, inline_value, &mut args)?
            }
            "--max-metadata-bytes" => {
                limits.max_metadata_bytes = parse_limit(option, inline_value, &mut args)?
            }
            "--max-path-bytes" => {
                limits.max_path_bytes = parse_limit(option, inline_value, &mut args)?
            }
            "--max-path-depth" => {
                limits.max_path_depth = parse_limit(option, inline_value, &mut args)?
            }
            value if value.starts_with('-') && value != "-" => {
                return Err(format!("unknown option: {value}"));
            }
            value => set_archive(&mut archive, value.to_owned())?,
        }
    }

    if help {
        return Ok(None);
    }
    archive
        .map(|path| Some((PathBuf::from(path), limits)))
        .ok_or_else(|| "an archive path is required (use '-' for stdin)".to_owned())
}

fn set_archive(archive: &mut Option<String>, value: String) -> Result<(), String> {
    if archive.replace(value).is_some() {
        return Err("specify exactly one archive path".to_owned());
    }
    Ok(())
}

fn parse_limit<T: std::str::FromStr>(
    option: &str,
    inline_value: Option<&str>,
    args: &mut impl Iterator<Item = String>,
) -> Result<T, String> {
    let value = match inline_value {
        Some(value) if !value.is_empty() => value.to_owned(),
        Some(_) => return Err(format!("missing value for {option}")),
        None => args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?,
    };
    value
        .parse()
        .map_err(|_| format!("invalid non-negative integer for {option}: {value}"))
}

fn inspect_and_print<R: Read>(reader: R, limits: Limits) -> i32 {
    match inspect(reader, &limits) {
        Ok(report) => {
            let valid = report.valid;
            match serde_json::to_writer(io::stdout().lock(), &report) {
                Ok(()) => {
                    println!();
                    if valid {
                        0
                    } else {
                        2
                    }
                }
                Err(error) => {
                    eprintln!("failed to write JSON report: {error}");
                    1
                }
            }
        }
        Err(error) => {
            let unsafe_archive = matches!(
                error.kind(),
                io::ErrorKind::InvalidData
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::InvalidInput
            );
            print_error(
                if unsafe_archive {
                    if error.kind() == io::ErrorKind::UnexpectedEof {
                        "truncated_archive"
                    } else {
                        "invalid_archive"
                    }
                } else {
                    "input_error"
                },
                &error,
            );
            if unsafe_archive {
                2
            } else {
                1
            }
        }
    }
}

fn print_error(code: &str, error: &io::Error) {
    let report = serde_json::json!({
        "valid": false,
        "complete": false,
        "archive_bytes": 0,
        "entries": [],
        "extraction_plan": [],
        "findings": [{
            "code": code,
            "path": null,
            "entry_index": null,
            "message": error.to_string()
        }]
    });
    println!("{report}");
}
