use serde::Serialize;
use std::{env, fs, process::ExitCode};
use wal_recovery_simulator::{
    crash_schedule_with_config, recover, simulate, Boundary, CrashPoint, Recovery, ScheduleConfig,
    WalRecord,
};

#[derive(Debug)]
struct Options {
    input: String,
    schedule: bool,
    require_fsync: bool,
    write_step: usize,
    fsync_step: usize,
}

#[derive(Serialize)]
struct ScheduledRecovery {
    crash: CrashPoint,
    durability: DurabilityAssumption,
    recovery: Recovery,
}

#[derive(Serialize)]
struct DurabilityAssumption {
    require_fsync: bool,
    durable_records: usize,
}

#[derive(Debug)]
struct LoadedLog {
    records: Vec<WalRecord>,
    diagnostics: Vec<String>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("wal-recovery-simulator: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = parse_args(env::args().skip(1))?;
    let contents = fs::read_to_string(&options.input)?;
    let mut log = parse_log(&contents)?;

    if options.schedule {
        let points = crash_schedule_with_config(
            log.records.len(),
            ScheduleConfig {
                write_interval: options.write_step,
                fsync_interval: options.fsync_step,
            },
        );
        let runs: Vec<_> = points
            .into_iter()
            .map(|crash| {
                let durable_records =
                    durable_prefix(log.records.len(), &crash, options.require_fsync);
                let mut recovery = simulate(&log.records, &crash, options.require_fsync);
                recovery.violations.extend(log.diagnostics.iter().cloned());
                ScheduledRecovery {
                    crash,
                    durability: DurabilityAssumption {
                        require_fsync: options.require_fsync,
                        durable_records,
                    },
                    recovery,
                }
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&runs)?);
    } else {
        let mut recovery = recover(&log.records);
        recovery.violations.append(&mut log.diagnostics);
        println!("{}", serde_json::to_string_pretty(&recovery)?);
    }
    Ok(())
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, Box<dyn std::error::Error>> {
    let mut input = None;
    let mut schedule = false;
    let mut require_fsync = false;
    let mut write_step = 1;
    let mut fsync_step = 1;
    let mut durability_options_used = false;
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("Usage: wal-recovery-simulator <records.json|records.jsonl> [--schedule] [--require-fsync] [--write-step N] [--fsync-step N]\n\nJSON input is an array of records; JSONL input is one record per line. A step of 0 disables that boundary class.");
                std::process::exit(0);
            }
            "--schedule" => schedule = true,
            "--require-fsync" => {
                require_fsync = true;
                durability_options_used = true;
            }
            "--write-step" => {
                write_step = parse_usize_arg(&mut args, "--write-step")?;
                durability_options_used = true;
            }
            "--fsync-step" => {
                fsync_step = parse_usize_arg(&mut args, "--fsync-step")?;
                durability_options_used = true;
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option: {value}").into())
            }
            value if input.is_none() => input = Some(value.to_owned()),
            value => return Err(format!("unexpected positional argument: {value}").into()),
        }
    }
    if durability_options_used && !schedule {
        return Err("--require-fsync and boundary steps require --schedule".into());
    }
    Ok(Options {
        input: input.ok_or("missing input file")?,
        schedule,
        require_fsync,
        write_step,
        fsync_step,
    })
}

fn parse_usize_arg(
    args: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<usize, Box<dyn std::error::Error>> {
    Ok(args
        .next()
        .ok_or_else(|| format!("missing value for {option}"))?
        .parse()?)
}

fn parse_log(input: &str) -> Result<LoadedLog, Box<dyn std::error::Error>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(LoadedLog {
            records: Vec::new(),
            diagnostics: Vec::new(),
        });
    }
    if trimmed.starts_with('[') {
        return match serde_json::from_str(trimmed) {
            Ok(records) => Ok(LoadedLog {
                records,
                diagnostics: Vec::new(),
            }),
            Err(error) => Ok(parse_json_array_prefix(trimmed, &error)),
        };
    }

    let mut records = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<WalRecord>(line) {
            Ok(record) => records.push(record),
            Err(error) => diagnostics.push(format!(
                "invalid JSONL record on line {}: {error}",
                index + 1
            )),
        }
    }
    Ok(LoadedLog {
        records,
        diagnostics,
    })
}

fn parse_json_array_prefix(input: &str, original_error: &serde_json::Error) -> LoadedLog {
    let bytes = input.as_bytes();
    let mut records = Vec::new();
    let mut diagnostics = Vec::new();
    let mut index = 1;
    let mut closed = false;
    let mut have_item = false;
    let mut after_comma = false;

    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index == bytes.len() {
            break;
        }
        if bytes[index] == b',' {
            if !have_item || after_comma {
                diagnostics.push(format!(
                    "unexpected comma in JSON array near line {}",
                    line_number(input, index)
                ));
                break;
            }
            after_comma = true;
            index += 1;
            continue;
        }
        if bytes[index] == b']' {
            if after_comma {
                diagnostics.push(format!(
                    "trailing comma in JSON array near line {}",
                    line_number(input, index)
                ));
            }
            closed = true;
            index += 1;
            break;
        }
        if bytes[index] != b'{' {
            diagnostics.push(format!(
                "invalid JSON array value near line {}",
                line_number(input, index)
            ));
            break;
        }
        if have_item && !after_comma {
            diagnostics.push(format!(
                "missing comma in JSON array near line {}",
                line_number(input, index)
            ));
        }
        have_item = true;
        after_comma = false;

        let start = index;
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        while index < bytes.len() {
            let byte = bytes[index];
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
            } else {
                match byte {
                    b'"' => in_string = true,
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            index += 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            index += 1;
        }

        if depth != 0 {
            diagnostics.push(format!(
                "truncated JSON array record starting on line {}",
                line_number(input, start)
            ));
            break;
        }
        match serde_json::from_str::<WalRecord>(&input[start..index]) {
            Ok(record) => records.push(record),
            Err(error) => diagnostics.push(format!(
                "invalid JSON array record on line {}: {error}",
                line_number(input, start)
            )),
        }
    }

    if !closed {
        diagnostics.push(format!(
            "truncated or malformed JSON array: {original_error}"
        ));
    } else if !input[index..].trim().is_empty() {
        diagnostics.push("trailing data after JSON array".into());
    }
    LoadedLog {
        records,
        diagnostics,
    }
}

fn line_number(input: &str, offset: usize) -> usize {
    input[..offset]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1
}

fn durable_prefix(record_count: usize, crash: &CrashPoint, require_fsync: bool) -> usize {
    let written = crash.after_record.min(record_count);
    match crash.boundary {
        Boundary::Append if require_fsync => 0,
        Boundary::Append | Boundary::Flush => written,
        Boundary::Commit => written,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_log;
    use wal_recovery_simulator::{RecordKind, WalRecord};

    #[test]
    fn jsonl_torn_tail_is_reported_while_complete_prefix_is_retained() {
        let record = WalRecord::new(
            8,
            1,
            RecordKind::Put {
                key: "k".into(),
                value: "v".into(),
            },
        );
        let input = format!(
            "{}\n{{\"transaction_id\":",
            serde_json::to_string(&record).unwrap()
        );

        let loaded = parse_log(&input).unwrap();
        assert_eq!(loaded.records, vec![record]);
        assert_eq!(loaded.diagnostics.len(), 1);
        assert!(loaded.diagnostics[0].contains("line 2"));
    }

    #[test]
    fn json_array_round_trips_typed_records() {
        let record = WalRecord::new(9, 1, RecordKind::Commit);
        let input = serde_json::to_string(&vec![record.clone()]).unwrap();

        let loaded = parse_log(&input).unwrap();
        assert_eq!(loaded.records, vec![record]);
        assert!(loaded.diagnostics.is_empty());
    }

    #[test]
    fn truncated_json_array_retains_complete_records_and_reports_torn_tail() {
        let record = WalRecord::new(10, 1, RecordKind::Commit);
        let input = format!(
            "[{}, {{\"transaction_id\":",
            serde_json::to_string(&record).unwrap()
        );

        let loaded = parse_log(&input).unwrap();
        assert_eq!(loaded.records, vec![record]);
        assert!(loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.contains("truncated")));
    }
}
