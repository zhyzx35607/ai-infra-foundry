//! Command-line interface for exercising the snapshot transfer/install path.

use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;

const USAGE: &str = "Usage: raft-snapshot-installer simulate <fixture.json> [--interrupt-after N] [--resume] [--json]";

#[derive(Debug, PartialEq, Eq)]
struct Options {
    fixture: PathBuf,
    interrupt_after: Option<usize>,
    resume: bool,
    json: bool,
}

/// Parse and execute the simulator command using the process arguments.
pub fn run() -> Result<(), Box<dyn Error>> {
    let Some(options) = parse(std::env::args_os().skip(1))? else {
        println!("{USAGE}");
        return Ok(());
    };
    let report = crate::simulate(&options.fixture, options.interrupt_after, options.resume)?;

    let report = serde_json::to_value(report)?;
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let field = |name: &str| match report.get(name) {
            Some(serde_json::Value::String(value)) => value.clone(),
            Some(value) => value.to_string(),
            None => "<missing>".to_owned(),
        };
        println!(
            "{}: snapshot index {} term {}, received {}/{} chunks, installed={}, resumed={}, digest={}",
            field("status"),
            field("snapshot_index"),
            field("snapshot_term"),
            field("received_chunks"),
            field("total_chunks"),
            field("installed"),
            field("resumed"),
            field("digest"),
        );
    }
    Ok(())
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, Box<dyn Error>> {
    let mut args = args.into_iter();
    let Some(command) = args.next() else {
        return Err(USAGE.into());
    };
    let command = command
        .into_string()
        .map_err(|_| "command name must be valid UTF-8")?;
    if command == "--help" || command == "-h" {
        return Ok(None);
    }
    if command != "simulate" {
        return Err(format!("unknown command '{command}'\n{USAGE}").into());
    }

    let mut fixture = None;
    let mut interrupt_after = None;
    let mut resume = false;
    let mut json = false;
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "arguments must be valid UTF-8")?;
        match arg.as_str() {
            "--interrupt-after" => {
                if interrupt_after.is_some() {
                    return Err("--interrupt-after may only be specified once".into());
                }
                let Some(value) = args.next() else {
                    return Err("--interrupt-after requires a chunk count".into());
                };
                let value = value
                    .into_string()
                    .map_err(|_| "chunk count must be valid UTF-8")?;
                interrupt_after = Some(value.parse::<usize>().map_err(|_| {
                    format!("invalid chunk count '{value}': expected a non-negative integer")
                })?);
            }
            "--resume" => {
                if resume {
                    return Err("--resume may only be specified once".into());
                }
                resume = true;
            }
            "--json" => {
                if json {
                    return Err("--json may only be specified once".into());
                }
                json = true;
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option '{option}'").into());
            }
            _ if fixture.is_some() => {
                return Err(format!("unexpected extra argument '{arg}'").into());
            }
            _ => fixture = Some(PathBuf::from(arg)),
        }
    }

    let Some(fixture) = fixture else {
        return Err(format!("missing fixture path\n{USAGE}").into());
    };
    Ok(Some(Options {
        fixture,
        interrupt_after,
        resume,
        json,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_requested_interrupted_resume_invocation() {
        let options = parse(os(&[
            "simulate",
            "projects/raft-snapshot-installer/fixtures/snapshot.json",
            "--interrupt-after",
            "3",
            "--resume",
            "--json",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            options,
            Options {
                fixture: PathBuf::from("projects/raft-snapshot-installer/fixtures/snapshot.json"),
                interrupt_after: Some(3),
                resume: true,
                json: true,
            }
        );
    }

    #[test]
    fn rejects_missing_and_malformed_arguments() {
        assert!(parse(os(&["simulate"])).is_err());
        assert!(parse(os(&["simulate", "snap.json", "--interrupt-after", "x"])).is_err());
        assert!(parse(os(&["simulate", "snap.json", "--surprise"])).is_err());
    }

    #[test]
    fn help_is_a_successful_parse_result() {
        assert_eq!(parse(os(&["--help"])).unwrap(), None);
    }
}
