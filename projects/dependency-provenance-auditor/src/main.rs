use std::{env, fs::File, io::Read, process};

fn usage() -> ! {
    eprintln!(
        "usage: dependency-provenance-auditor <lock-graph.json> <provenance.json> [--pretty]"
    );
    process::exit(2)
}

fn read_bounded(path: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
    let mut bytes = Vec::new();
    file.take((dependency_provenance_auditor::MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {path}: {e}"))?;
    if bytes.len() > dependency_provenance_auditor::MAX_INPUT_BYTES {
        return Err(format!("{path} exceeds 16 MiB limit"));
    }
    Ok(bytes)
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(graph_path) = args.next() else {
        usage()
    };
    let Some(provenance_path) = args.next() else {
        usage()
    };
    let pretty = match args.next().as_deref() {
        None => false,
        Some("--pretty") => true,
        _ => usage(),
    };
    let result = read_bounded(&graph_path).and_then(|graph| {
        read_bounded(&provenance_path).and_then(|provenance| {
            dependency_provenance_auditor::parse_and_audit(&graph, &provenance)
        })
    });
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            eprintln!("{error}");
            process::exit(2);
        }
    };
    let output = if pretty {
        serde_json::to_string_pretty(&report)
    } else {
        serde_json::to_string(&report)
    }
    .expect("report serialization");
    println!("{output}");
    if !report.valid {
        process::exit(1);
    }
}
