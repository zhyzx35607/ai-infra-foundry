use std::{env, fs, process};
use streaming_backpressure_planner::Pipeline;

fn main() {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        usage();
        process::exit(2)
    };
    let Some(path) = args.next() else {
        usage();
        process::exit(2)
    };
    let input = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot read input: {e}");
            process::exit(2)
        }
    };
    let pipeline: Pipeline = match serde_json::from_str(&input) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("invalid pipeline JSON: {e}");
            process::exit(2)
        }
    };
    let result = match command.as_str() {
        "simulate" if args.len() == 0 => pipeline
            .simulate()
            .map(|r| serde_json::to_value(r).unwrap()),
        "size" => {
            let window = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let max = args
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(usize::MAX);
            let guarantee = args.next().map(|s| s == "--no-loss").unwrap_or(false);
            if args.len() != 0 {
                usage();
                process::exit(2)
            }
            pipeline
                .size_buffers(window, max, guarantee)
                .map(|r| serde_json::to_value(r).unwrap())
        }
        _ => {
            usage();
            process::exit(2)
        }
    };
    match result {
        Ok(value) => println!("{}", serde_json::to_string_pretty(&value).unwrap()),
        Err(e) => {
            eprintln!("planning failed: {e}");
            process::exit(2)
        }
    }
}

fn usage() {
    eprintln!("Usage: streaming-backpressure-planner simulate <pipeline.json>\n       streaming-backpressure-planner size <pipeline.json> <burst-window-ticks> <max-capacity> [--no-loss]");
}
