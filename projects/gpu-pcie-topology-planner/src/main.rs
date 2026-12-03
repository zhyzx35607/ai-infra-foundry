use gpu_pcie_topology_planner::{plan, synthetic_request, PlanRequest};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::process;

const USAGE: &str = "Usage: gpu-pcie-topology-planner [REQUEST.json | -]\n       gpu-pcie-topology-planner --synthetic single-root|multi-switch\n\nReads a PlanRequest JSON document from a file or stdin and writes a deterministic JSON report.\n";

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let request = match arguments.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            print!("{USAGE}");
            return Ok(());
        }
        [flag, scenario] if flag == "--synthetic" => synthetic_request(scenario)?,
        [] => read_stdin_request()?,
        [path] => read_request(path)?,
        _ => return Err(USAGE.to_owned()),
    };

    let report = plan(&request).map_err(|error| error.to_string())?;
    let output = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
    println!("{output}");
    Ok(())
}

fn read_request(path: &str) -> Result<PlanRequest, String> {
    let input = if path == "-" {
        read_stdin()?
    } else {
        fs::read_to_string(path).map_err(|error| format!("cannot read `{path}`: {error}"))?
    };
    parse_request(&input)
}

fn read_stdin_request() -> Result<PlanRequest, String> {
    parse_request(&read_stdin()?)
}

fn read_stdin() -> Result<String, String> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|error| format!("cannot read stdin: {error}"))?;
    Ok(input)
}

fn parse_request(input: &str) -> Result<PlanRequest, String> {
    serde_json::from_str(input).map_err(|error| format!("invalid request JSON: {error}"))
}
