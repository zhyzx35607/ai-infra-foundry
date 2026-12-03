use fault_schedule_generator::{
    generate, read_jsonl, to_jsonl, validate, Config, Fault, ValidationLimits,
    DEFAULT_MAX_DURATION, DEFAULT_MAX_EVENTS,
};
use std::{
    env, fs,
    io::{self, BufReader, Write},
    process,
};

const USAGE: &str = "usage: fault-schedule-generator generate CONFIG.json | fault-schedule-generator validate SCHEDULE.jsonl [--max-events N] [--max-duration T] | fault-schedule-generator summarize SCHEDULE.jsonl [--max-events N] [--max-duration T]";

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("error: {message}");
    process::exit(2);
}

fn parse_limits(args: &[String]) -> ValidationLimits {
    let mut limits = ValidationLimits::default();
    let mut saw_max_events = false;
    let mut saw_max_duration = false;
    let mut index = 0;

    while index < args.len() {
        let option = args[index].as_str();
        let value = args.get(index + 1).unwrap_or_else(|| {
            fail(format!("missing value for {option}\n{USAGE}"));
        });
        match option {
            "--max-events" => {
                if saw_max_events {
                    fail("--max-events may be specified only once");
                }
                saw_max_events = true;
                let max_events = value
                    .parse::<usize>()
                    .unwrap_or_else(|error| fail(format!("invalid --max-events value: {error}")));
                if max_events > DEFAULT_MAX_EVENTS {
                    fail(format!(
                        "--max-events cannot exceed the hard limit {DEFAULT_MAX_EVENTS}"
                    ));
                }
                limits.max_events = max_events;
            }
            "--max-duration" => {
                if saw_max_duration {
                    fail("--max-duration may be specified only once");
                }
                saw_max_duration = true;
                let max_duration = value
                    .parse::<u64>()
                    .unwrap_or_else(|error| fail(format!("invalid --max-duration value: {error}")));
                if max_duration > DEFAULT_MAX_DURATION {
                    fail(format!(
                        "--max-duration cannot exceed the hard limit {DEFAULT_MAX_DURATION}"
                    ));
                }
                limits.max_duration = max_duration;
            }
            _ => fail(format!("unknown option {option:?}\n{USAGE}")),
        }
        index += 2;
    }
    limits
}

fn load_schedule(path: &str) -> fault_schedule_generator::Schedule {
    let file =
        fs::File::open(path).unwrap_or_else(|error| fail(format!("cannot open {path:?}: {error}")));
    read_jsonl(BufReader::new(file), DEFAULT_MAX_EVENTS)
        .unwrap_or_else(|error| fail(format!("invalid schedule: {error}")))
}

fn report_violations(seed: u64, report: &fault_schedule_generator::ValidationReport) -> ! {
    eprintln!(
        "invalid: seed={seed} event_count={} simulated_duration={}",
        report.event_count, report.simulated_duration,
    );
    for issue in &report.violations {
        eprintln!("  {issue}");
    }
    if report.violations_truncated {
        eprintln!("  additional validation issues were omitted after the report limit");
    }
    process::exit(2);
}

fn generate_command(config_path: &str) {
    let config_text = fs::read_to_string(config_path)
        .unwrap_or_else(|error| fail(format!("cannot read {config_path:?}: {error}")));
    let config: Config = serde_json::from_str(&config_text)
        .unwrap_or_else(|error| fail(format!("invalid configuration: {error}")));
    let schedule = generate(&config).unwrap_or_else(|error| fail(error));
    let jsonl = to_jsonl(&schedule)
        .unwrap_or_else(|error| fail(format!("cannot serialize schedule: {error}")));
    let stdout = io::stdout();
    let mut output = stdout.lock();
    output
        .write_all(jsonl.as_bytes())
        .unwrap_or_else(|error| fail(format!("cannot write schedule: {error}")));
}

fn validate_or_summarize(path: &str, args: &[String], summarize: bool) {
    let limits = parse_limits(args);
    let schedule = load_schedule(path);
    let report = validate(&schedule, limits);
    if !report.is_valid() {
        report_violations(schedule.seed, &report);
    }

    if !summarize {
        println!(
            "valid: seed={} event_count={} simulated_duration={}",
            schedule.seed, report.event_count, report.simulated_duration
        );
        return;
    }

    let mut delay = 0_usize;
    let mut loss = 0_usize;
    let mut duplicate = 0_usize;
    let mut restart = 0_usize;
    for event in &schedule.events {
        match &event.fault {
            Fault::Delay { .. } => delay += 1,
            Fault::Loss => loss += 1,
            Fault::Duplicate { .. } => duplicate += 1,
            Fault::Restart => restart += 1,
        }
    }
    println!(
        "seed={} event_count={} simulated_duration={} delay={} loss={} duplicate={} restart={}",
        schedule.seed,
        report.event_count,
        report.simulated_duration,
        delay,
        loss,
        duplicate,
        restart
    );
}

fn run() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        fail(USAGE);
    }

    match args[1].as_str() {
        "generate" if args.len() == 3 => generate_command(&args[2]),
        "generate" => fail(USAGE),
        "validate" | "summarize" if args.len() >= 3 => {
            validate_or_summarize(&args[2], &args[3..], args[1] == "summarize");
        }
        "validate" | "summarize" => fail(USAGE),
        _ => fail(USAGE),
    }
}

fn main() {
    run();
}
