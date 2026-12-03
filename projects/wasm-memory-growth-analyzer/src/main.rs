use std::{env, process::ExitCode};
use wasm_memory_growth_analyzer::{analyze, parse_manifest_file, parse_module_file};

const USAGE: &str = "usage: wasm-memory-growth-analyzer MODULE.wasm EVENTS.json [MAX_PAGES] [HEADROOM_RATIO] [HOTSPOT_PAGES]";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("analysis failed: {message}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() == 1 && matches!(args[0].as_str(), "--help" | "-h") {
        println!("{USAGE}\nThe report is deterministic JSON.");
        return Ok(ExitCode::SUCCESS);
    }
    if !(2..=5).contains(&args.len()) {
        return Err(USAGE.into());
    }

    let max_pages = args
        .get(2)
        .map(|value| parse_number::<u64>(value, "MAX_PAGES"))
        .transpose()?;
    let headroom_ratio = args
        .get(3)
        .map(|value| parse_number::<f64>(value, "HEADROOM_RATIO"))
        .transpose()?
        .unwrap_or(0.75);
    if !headroom_ratio.is_finite() || !(0.0..=1.0).contains(&headroom_ratio) {
        return Err("HEADROOM_RATIO must be finite and between 0 and 1".into());
    }
    let hotspot_pages = args
        .get(4)
        .map(|value| parse_number::<u64>(value, "HOTSPOT_PAGES"))
        .transpose()?
        .unwrap_or(256);
    if hotspot_pages == 0 {
        return Err("HOTSPOT_PAGES must be greater than zero".into());
    }

    let memories = parse_module_file(args[0].as_ref()).map_err(|error| error.to_string())?;
    let manifest = parse_manifest_file(args[1].as_ref()).map_err(|error| error.to_string())?;
    let report = analyze(memories, manifest, max_pages, headroom_ratio, hotspot_pages);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    let failed = report.findings.iter().any(|finding| {
        matches!(
            finding.code.as_str(),
            "growth_failure_risk"
                | "maximum_bound_violation"
                | "allocation_exceeds_memory_capacity"
                | "allocation_overflow"
        )
    });
    Ok(if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn parse_number<T: std::str::FromStr>(value: &str, name: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("invalid {name}: {value:?}"))
}
