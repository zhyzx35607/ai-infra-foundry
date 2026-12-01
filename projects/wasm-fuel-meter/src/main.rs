use std::{collections::BTreeMap, env, fs::File, io::Read, path::PathBuf, process::ExitCode};
use wasm_fuel_meter::{analyze, CostModel, Limits};

struct Cli {
    module: PathBuf,
    fuel: u64,
    max_module_bytes: usize,
    max_memory_pages: u64,
    max_imports: usize,
    loop_multiplier: u64,
    default_opcode_cost: u64,
    opcode_costs: Vec<String>,
    human: bool,
}

fn main() -> ExitCode {
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(error) => { eprintln!("{error}\nusage: wasm-fuel-meter MODULE [--fuel N] [--max-module-bytes N] [--max-memory-pages N] [--max-imports N] [--loop-multiplier N] [--default-opcode-cost N] [--opcode-cost OPCODE=COST]... [--human]"); return ExitCode::FAILURE; }
    };
    let file = match File::open(&cli.module) {
        Ok(file) => file,
        Err(error) => { eprintln!("cannot read {}: {error}", cli.module.display()); return ExitCode::FAILURE; }
    };
    let read_limit = u64::try_from(cli.max_module_bytes).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::new();
    if let Err(error) = file.take(read_limit).read_to_end(&mut bytes) {
        eprintln!("cannot read {}: {error}", cli.module.display());
        return ExitCode::FAILURE;
    }
    let mut opcode_costs = BTreeMap::new();
    for entry in cli.opcode_costs {
        let Some((opcode, cost)) = entry.split_once('=') else { eprintln!("invalid opcode cost {entry:?}, expected OPCODE=COST"); return ExitCode::FAILURE; };
        let parsed_opcode = opcode.strip_prefix("0x").map_or_else(|| opcode.parse::<u8>(), |hex| u8::from_str_radix(hex, 16));
        let (Ok(opcode), Ok(cost)) = (parsed_opcode, cost.parse::<u64>()) else { eprintln!("invalid opcode cost {entry:?}"); return ExitCode::FAILURE; };
        opcode_costs.insert(opcode, cost);
    }
    let limits = Limits { fuel: cli.fuel, max_module_bytes: cli.max_module_bytes, max_memory_pages: cli.max_memory_pages, max_imports: cli.max_imports, loop_multiplier: cli.loop_multiplier };
    let costs = CostModel { default: cli.default_opcode_cost, opcode_costs };
    match analyze(&bytes, &limits, &costs) {
        Ok(report) => {
            if cli.human {
                println!("WebAssembly static analysis");
                println!("module bytes: {}", report.module_bytes);
                println!("functions: {} imported, {} defined", report.imported_functions, report.defined_functions);
                println!("memory: {} minimum pages, maximum {:?}", report.memory_min_pages, report.memory_max_pages);
                println!("estimated fuel: {} (limit {}, exceeded: {})", report.estimated_fuel, report.fuel_limit, report.fuel_limit_exceeded);
                for finding in &report.findings { println!("{:?} [{}] {}", finding.severity, finding.code, finding.message); }
            } else {
                match serde_json::to_string(&report) { Ok(json) => println!("{json}"), Err(error) => { eprintln!("cannot serialize report: {error}"); return ExitCode::FAILURE; } }
            }
            if report.fuel_limit_exceeded || report.findings.iter().any(|finding| finding.severity == wasm_fuel_meter::Severity::Error) { ExitCode::FAILURE } else { ExitCode::SUCCESS }
        }
        Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
    }
}

fn parse_args() -> Result<Cli, String> {
    let mut args = env::args().skip(1);
    let Some(first) = args.next() else { return Err("a module path is required".into()); };
    if first == "--help" || first == "-h" { return Err("Conservatively estimate WebAssembly fuel and resource risk without executing modules".into()); }
    let mut cli = Cli { module: PathBuf::from(first), fuel: 1_000_000, max_module_bytes: 16 * 1024 * 1024, max_memory_pages: 1024, max_imports: 64, loop_multiplier: 1000, default_opcode_cost: 1, opcode_costs: Vec::new(), human: false };
    while let Some(option) = args.next() {
        if option == "--human" { cli.human = true; continue; }
        let value = args.next().ok_or_else(|| format!("{option} requires a value"))?;
        match option.as_str() {
            "--fuel" => cli.fuel = value.parse().map_err(|_| "invalid fuel value".to_owned())?,
            "--max-module-bytes" => cli.max_module_bytes = value.parse().map_err(|_| "invalid module size".to_owned())?,
            "--max-memory-pages" => cli.max_memory_pages = value.parse().map_err(|_| "invalid memory page limit".to_owned())?,
            "--max-imports" => cli.max_imports = value.parse().map_err(|_| "invalid import limit".to_owned())?,
            "--loop-multiplier" => cli.loop_multiplier = value.parse().map_err(|_| "invalid loop multiplier".to_owned())?,
            "--default-opcode-cost" => cli.default_opcode_cost = value.parse().map_err(|_| "invalid default opcode cost".to_owned())?,
            "--opcode-cost" => cli.opcode_costs.push(value),
            _ => return Err(format!("unknown option {option}")),
        }
    }
    Ok(cli)
}
