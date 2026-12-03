use protocol_state_fuzzer::{generate, minimize, model::Model, replay, Conversation, Mode};
use serde::Serialize;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};

const USAGE: &str = "Usage:\n  protocol-fuzz generate --model FILE --seed N [--count N] [--max-len N] [--mode valid|mutate]\n  protocol-fuzz replay --model FILE [INPUT|-]\n  protocol-fuzz minimize --model FILE [INPUT|-]\n\nEach input line is one JSON conversation; output is compact JSONL.\n";

#[derive(Debug)]
struct GenerateOptions {
    model: String,
    seed: u64,
    count: usize,
    max_len: usize,
    mode: Mode,
}

fn take_value(args: &[String], index: &mut usize, option: &str) -> Result<String, String> {
    let value = args
        .get(*index + 1)
        .ok_or_else(|| format!("missing value for {option}"))?;
    if value.starts_with("--") {
        return Err(format!("missing value for {option}"));
    }
    *index += 2;
    Ok(value.clone())
}

fn parse_generate(args: &[String]) -> Result<GenerateOptions, String> {
    let mut model = None;
    let mut seed = None;
    let mut count = 1_usize;
    let mut max_len = 16_usize;
    let mut mode = Mode::Valid;
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "--model" => model = Some(take_value(args, &mut index, "--model")?),
            "--seed" => {
                let value = take_value(args, &mut index, "--seed")?;
                seed = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid integer for --seed: {value}"))?,
                );
            }
            "--count" => {
                let value = take_value(args, &mut index, "--count")?;
                count = value
                    .parse()
                    .map_err(|_| format!("invalid integer for --count: {value}"))?;
            }
            "--max-len" => {
                let value = take_value(args, &mut index, "--max-len")?;
                max_len = value
                    .parse()
                    .map_err(|_| format!("invalid integer for --max-len: {value}"))?;
            }
            "--mode" => {
                let value = take_value(args, &mut index, "--mode")?;
                mode = match value.as_str() {
                    "valid" => Mode::Valid,
                    "mutate" => Mode::Mutate,
                    _ => return Err(format!("invalid mode {value:?}; expected valid or mutate")),
                };
            }
            option => return Err(format!("unknown option {option}\n{USAGE}")),
        }
    }

    Ok(GenerateOptions {
        model: model.ok_or_else(|| format!("--model is required\n{USAGE}"))?,
        seed: seed.ok_or_else(|| format!("--seed is required\n{USAGE}"))?,
        count,
        max_len,
        mode,
    })
}

fn parse_model_and_input(args: &[String]) -> Result<(String, Option<String>), String> {
    let mut model = None;
    let mut input = None;
    let mut index = 0;

    while index < args.len() {
        if args[index] == "--model" {
            model = Some(take_value(args, &mut index, "--model")?);
        } else if args[index].starts_with('-') && args[index] != "-" {
            return Err(format!("unknown option {}\n{USAGE}", args[index]));
        } else {
            if input.is_some() {
                return Err(format!("only one input path is allowed\n{USAGE}"));
            }
            input = Some(args[index].clone());
            index += 1;
        }
    }

    Ok((
        model.ok_or_else(|| format!("--model is required\n{USAGE}"))?,
        input,
    ))
}

fn load_model(path: &str) -> Result<Model, String> {
    let file = File::open(path).map_err(|error| format!("cannot open model {path:?}: {error}"))?;
    let model: Model = serde_json::from_reader(BufReader::new(file))
        .map_err(|error| format!("invalid model JSON in {path:?}: {error}"))?;
    model
        .validate()
        .map_err(|error| format!("invalid model {path:?}: {error}"))?;
    Ok(model)
}

fn write_json_line<T: Serialize>(output: &mut impl Write, value: &T) -> Result<(), String> {
    serde_json::to_writer(&mut *output, value).map_err(|error| error.to_string())?;
    output.write_all(b"\n").map_err(|error| error.to_string())
}

fn with_input<T>(
    input: Option<&str>,
    operation: impl FnOnce(&mut dyn BufRead) -> Result<T, String>,
) -> Result<T, String> {
    match input {
        Some(path) if path != "-" => {
            let file =
                File::open(path).map_err(|error| format!("cannot open input {path:?}: {error}"))?;
            operation(&mut BufReader::new(file))
        }
        _ => operation(&mut BufReader::new(io::stdin().lock())),
    }
}

fn process_jsonl(
    input: &mut dyn BufRead,
    mut process: impl FnMut(Conversation) -> Result<(), String>,
) -> Result<(), String> {
    let mut line = String::new();
    let mut line_number = 0_usize;
    loop {
        line.clear();
        let bytes = input
            .read_line(&mut line)
            .map_err(|error| format!("could not read input: {error}"))?;
        if bytes == 0 {
            return Ok(());
        }
        line_number += 1;
        if line.trim().is_empty() {
            continue;
        }
        let conversation = serde_json::from_str(&line)
            .map_err(|error| format!("invalid conversation on line {line_number}: {error}"))?;
        process(conversation).map_err(|error| format!("processing line {line_number}: {error}"))?;
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(command) = args.first() else {
        return Err(USAGE.into());
    };

    if command == "--help"
        || command == "-h"
        || command == "help"
        || args[1..].iter().any(|arg| arg == "--help" || arg == "-h")
    {
        print!("{USAGE}");
        return Ok(());
    }

    match command.as_str() {
        "generate" => {
            let options = parse_generate(&args[1..])?;
            let model = load_model(&options.model)?;
            let cases = generate(
                &model,
                options.seed,
                options.count,
                options.max_len,
                options.mode,
            )
            .map_err(|error| error.to_string())?;
            let stdout = io::stdout();
            let mut output = stdout.lock();
            for case in cases {
                write_json_line(&mut output, &case)?;
            }
            Ok(())
        }
        "replay" | "minimize" => {
            let (model_path, input_path) = parse_model_and_input(&args[1..])?;
            let model = load_model(&model_path)?;
            with_input(input_path.as_deref(), |input| {
                let stdout = io::stdout();
                let mut output = stdout.lock();
                process_jsonl(input, |conversation| {
                    if command == "replay" {
                        let report = replay(&model, &conversation);
                        write_json_line(&mut output, &report)
                    } else {
                        let reduced =
                            minimize(&model, &conversation).map_err(|error| error.to_string())?;
                        write_json_line(&mut output, &reduced)
                    }
                })
            })
        }
        _ => Err(format!("unknown command {command:?}\n{USAGE}")),
    }
}

fn main() {
    if let Err(error) = run(&env::args().skip(1).collect::<Vec<_>>()) {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
