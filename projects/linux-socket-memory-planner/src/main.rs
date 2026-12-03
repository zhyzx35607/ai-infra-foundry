use linux_socket_memory_planner::Workload;
use std::{
    env, fs,
    io::{self, Write},
    process,
};

#[derive(Default)]
struct Options {
    input: Option<String>,
    output: Option<String>,
}

fn usage() -> &'static str {
    "Usage: linux-socket-memory-planner --input PATH [--output PATH]\n\
     Estimate Linux socket queue occupancy, charged memory, and capacity cliffs.\n\
     Options:\n\
       --input PATH   Workload JSON input (required)\n\
       --output PATH  Write JSON report to PATH (default: stdout)\n\
       -h, --help     Show this help"
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut options = Options::default();
    while let Some(option) = args.next() {
        if option == "-h" || option == "--help" {
            return Ok(None);
        }
        if !matches!(option.as_str(), "--input" | "--output") {
            return Err(format!("unknown option: {option}\n\n{}", usage()));
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        let destination = if option == "--input" {
            &mut options.input
        } else {
            &mut options.output
        };
        if destination.replace(value).is_some() {
            return Err(format!("option specified more than once: {option}"));
        }
    }
    if options.input.is_none() {
        return Err(format!("missing required --input PATH\n\n{}", usage()));
    }
    Ok(Some(options))
}

fn run() -> Result<(), String> {
    let options = match parse_args(env::args().skip(1))? {
        Some(options) => options,
        None => {
            println!("{}", usage());
            return Ok(());
        }
    };
    let input_path = options.input.as_deref().expect("required above");
    let input = fs::read_to_string(input_path)
        .map_err(|error| format!("could not read workload {input_path:?}: {error}"))?;
    let workload: Workload = serde_json::from_str(&input)
        .map_err(|error| format!("invalid workload JSON {input_path:?}: {error}"))?;
    let report = workload
        .estimate()
        .map_err(|error| format!("invalid workload: {error}"))?;
    let output = serde_json::to_vec_pretty(&report)
        .map_err(|error| format!("could not serialize report: {error}"))?;
    match options.output {
        Some(path) => fs::write(&path, output)
            .map_err(|error| format!("could not write report {path:?}: {error}"))?,
        None => {
            let stdout = io::stdout();
            let mut writer = stdout.lock();
            writer
                .write_all(&output)
                .and_then(|()| writer.write_all(b"\n"))
                .map_err(|error| format!("could not write report to stdout: {error}"))?;
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
