use crate::engine::infer_graph;
use crate::ir::Graph;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;

/// Run the command-line interface. The JSON report is written to stdout so it
/// remains directly consumable by scripts; input and inference failures are
/// returned to `main` and shown on stderr.
pub fn run_cli(args: impl IntoIterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let mut args = args.into_iter();
    let Some(command) = args.next() else {
        return Err(usage().into());
    };

    if command == "--help" || command == "-h" {
        print!("{}", usage());
        return Ok(());
    }
    if command != "infer" {
        return Err(format!("unknown command `{command}`\n{}", usage()).into());
    }

    let Some(input_path) = args.next() else {
        return Err(format!("infer requires a graph JSON path\n{}", usage()).into());
    };
    for arg in args {
        match arg.as_str() {
            "--json" => {}
            "--help" | "-h" => {
                print!("{}", usage());
                return Ok(());
            }
            _ => return Err(format!("unknown infer option `{arg}`\n{}", usage()).into()),
        }
    }
    // JSON is the stable interchange format. Accepting the explicit flag makes
    // scripts self-documenting while keeping the no-flag form convenient.

    let path = PathBuf::from(&input_path);
    let file = File::open(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot open graph `{}`: {error}", path.display()),
        )
    })?;
    let graph: Graph = serde_json::from_reader(BufReader::new(file)).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cannot parse graph `{}`: {error}", path.display()),
        )
    })?;

    let report = infer_graph(&graph);
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &report)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;

    if !report.diagnostics.is_empty() {
        return Err(format!(
            "inference reported {} diagnostic(s); see the JSON report for locations and details",
            report.diagnostics.len()
        )
        .into());
    }
    Ok(())
}

fn usage() -> &'static str {
    "Usage: onnx-shape-inference infer <graph.json> [--json]\n       onnx-shape-inference --help\n"
}
