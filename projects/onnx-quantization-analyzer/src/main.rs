use std::{env, fs::File, io, path::PathBuf};

fn main() {
    if let Err(error) = run() {
        eprintln!("onnx-quantization-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let report = if args
        .first()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        print_usage();
        return Ok(());
    } else if args
        .iter()
        .any(|arg| arg == "--graph" || arg == "--calibration" || arg == "--candidates")
    {
        let paths = parse_component_paths(&args)?;
        let graph = read_path(
            paths.graph.as_os_str(),
            onnx_quantization_analyzer::graph::MAX_GRAPH_BYTES,
            "graph",
        )?;
        let calibration = read_path(
            paths.calibration.as_os_str(),
            8 * 1024 * 1024,
            "calibration",
        )?;
        let candidates = read_path(paths.candidates.as_os_str(), 1024 * 1024, "candidates")?;
        onnx_quantization_analyzer::analyze_components(&graph, &calibration, &candidates)?
    } else {
        if args.len() > 1 {
            return Err("usage: onnx-quantization-analyzer [INPUT.json] or --graph GRAPH.json --calibration CAL.json --candidates CANDIDATES.json".into());
        }
        let input = match args.first() {
            Some(path) => read_path(
                path.as_os_str(),
                onnx_quantization_analyzer::MAX_INPUT_BYTES,
                "input",
            )?,
            None => onnx_quantization_analyzer::read_bounded(
                io::stdin().lock(),
                onnx_quantization_analyzer::MAX_INPUT_BYTES,
                "input",
            )?,
        };
        let input =
            std::str::from_utf8(&input).map_err(|error| format!("input is not UTF-8: {error}"))?;
        onnx_quantization_analyzer::analyze_json(input)?
    };
    serde_json::to_writer(io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}

struct ComponentPaths {
    graph: PathBuf,
    calibration: PathBuf,
    candidates: PathBuf,
}

fn parse_component_paths(args: &[std::ffi::OsString]) -> Result<ComponentPaths, String> {
    let mut graph = None;
    let mut calibration = None;
    let mut candidates = None;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index]
            .to_str()
            .ok_or_else(|| "command-line flags must be valid UTF-8".to_owned())?;
        index += 1;
        let value = args
            .get(index)
            .ok_or_else(|| format!("missing path after {flag}"))?;
        let destination = match flag {
            "--graph" => &mut graph,
            "--calibration" => &mut calibration,
            "--candidates" => &mut candidates,
            _ => return Err(format!("unknown option: {flag}")),
        };
        if destination.replace(PathBuf::from(value)).is_some() {
            return Err(format!("option {flag} was provided more than once"));
        }
        index += 1;
    }
    Ok(ComponentPaths {
        graph: graph.ok_or_else(|| "missing --graph".to_owned())?,
        calibration: calibration.ok_or_else(|| "missing --calibration".to_owned())?,
        candidates: candidates.ok_or_else(|| "missing --candidates".to_owned())?,
    })
}

fn read_path(path: &std::ffi::OsStr, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| format!("cannot open {label}: {error}"))?;
    onnx_quantization_analyzer::read_bounded(file, max_bytes, label)
}

fn print_usage() {
    println!(
        "Usage:\n  onnx-quantization-analyzer [INPUT.json]\n  onnx-quantization-analyzer --graph GRAPH.json --calibration CAL.json --candidates CANDIDATES.json\n\nWithout an input path, read the combined JSON document from stdin."
    );
}
