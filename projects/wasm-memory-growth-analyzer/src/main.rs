use std::{env, process::ExitCode};
use wasm_memory_growth_analyzer::{analyze, parse_manifest_file, parse_module_file};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 || args.len() > 6 {
        eprintln!("usage: wasm-memory-growth-analyzer MODULE.wasm EVENTS.json [MAX_PAGES] [HEADROOM_RATIO] [HOTSPOT_PAGES]");
        return ExitCode::from(2);
    }
    let max_pages = args.get(3).and_then(|s| s.parse().ok());
    let headroom = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0.75);
    let hotspot = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(256);
    let result = (|| {
        let memories = parse_module_file(args[1].as_ref())?;
        let manifest = parse_manifest_file(args[2].as_ref())?;
        let report = analyze(memories, manifest, max_pages, headroom, hotspot);
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("report serialization")
        );
        Ok::<bool, Box<dyn std::error::Error>>(
            !report
                .findings
                .iter()
                .any(|f| f.code == "growth_failure_risk" || f.code == "maximum_bound_violation"),
        )
    })();
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("analysis failed: {error}");
            ExitCode::from(2)
        }
    }
}
