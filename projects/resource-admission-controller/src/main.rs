use resource_admission_controller::{Config, Engine, Record, Report};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
};

#[derive(Default)]
struct Options {
    config: Option<String>,
    trace: Option<String>,
    output: Option<String>,
}

fn usage() -> &'static str {
    "Usage: resource-admission_controller --config PATH [--trace PATH] [--output PATH]\n\
     Replay JSONL records from PATH (or stdin when --trace is omitted / '-').\n\
     Write the JSON report to PATH, or stdout when --output is omitted.\n\
     Options:\n\
       --config PATH  JSON capacity, tenant limits, and scheduling policy (required)\n\
       --trace PATH   JSONL input; use '-' for stdin (default)\n\
       --output PATH  JSON report destination (default: stdout)\n\
       -h, --help     Show this help"
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut options = Options::default();

    while let Some(option) = args.next() {
        if option == "-h" || option == "--help" {
            return Ok(None);
        }
        if !matches!(option.as_str(), "--config" | "--trace" | "--output") {
            return Err(format!("unknown option: {option}\n\n{}", usage()));
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        let destination = match option.as_str() {
            "--config" => &mut options.config,
            "--trace" => &mut options.trace,
            "--output" => &mut options.output,
            _ => unreachable!("option was validated above"),
        };
        if destination.replace(value).is_some() {
            return Err(format!("option specified more than once: {option}"));
        }
    }

    if options.config.is_none() {
        return Err(format!("missing required --config PATH\n\n{}", usage()));
    }
    Ok(Some(options))
}

fn load_config(path: &str) -> Result<Config, String> {
    let file =
        File::open(path).map_err(|error| format!("could not open config {path:?}: {error}"))?;
    serde_json::from_reader(BufReader::new(file))
        .map_err(|error| format!("could not parse config {path:?}: {error}"))
}

fn replay_jsonl<R: BufRead>(reader: R, config: Config) -> Result<Report, String> {
    let mut engine = Engine::new(config).map_err(|error| format!("invalid config: {error}"))?;
    for (index, line) in reader.lines().enumerate() {
        let line_number = index + 1;
        let line =
            line.map_err(|error| format!("could not read trace line {line_number}: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: Record = serde_json::from_str(&line)
            .map_err(|error| format!("invalid trace line {line_number}: {error}"))?;
        engine
            .apply(record)
            .map_err(|error| format!("trace line {line_number}: {error}"))?;
    }
    Ok(engine.report())
}

fn run() -> Result<(), String> {
    let options = match parse_args(std::env::args().skip(1))? {
        Some(options) => options,
        None => {
            println!("{}", usage());
            return Ok(());
        }
    };

    let config_path = options.config.as_deref().expect("required above");
    let config = load_config(config_path)?;
    let report = match options.trace.as_deref() {
        None | Some("-") => replay_jsonl(io::stdin().lock(), config)?,
        Some(path) => {
            let file = File::open(path)
                .map_err(|error| format!("could not open trace {path:?}: {error}"))?;
            replay_jsonl(BufReader::new(file), config)?
        }
    };

    let output = serde_json::to_vec_pretty(&report)
        .map_err(|error| format!("could not serialize report: {error}"))?;
    match options.output {
        Some(path) => {
            fs::write(&path, output)
                .map_err(|error| format!("could not write report {path:?}: {error}"))?;
        }
        None => {
            let stdout = io::stdout();
            let mut output_stream = stdout.lock();
            output_stream
                .write_all(&output)
                .and_then(|()| output_stream.write_all(b"\n"))
                .map_err(|error| format!("could not write report to stdout: {error}"))?;
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
