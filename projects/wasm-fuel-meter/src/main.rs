use serde::Deserialize;
use std::{collections::BTreeMap, env, fs, io::Read, path::PathBuf, process::ExitCode};
use wasm_fuel_meter::{analyze, CostModel, Limits};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: u32,
    default_instruction_cost: u64,
    instruction_costs: BTreeMap<String, u64>,
    host_import_costs: BTreeMap<String, u64>,
}
struct Cli {
    module: PathBuf,
    profile: PathBuf,
    fuel: u64,
    human: bool,
}
fn main() -> ExitCode {
    if env::args().nth(1).as_deref() == Some("generate") {
        return generate();
    }
    let cli = match args() {
        Ok(v) => v,
        Err(e) => {
            eprintln!(
                "{e}\nusage: wasm-fuel-meter MODULE --profile PROFILE.json [--fuel N] [--human]"
            );
            return ExitCode::FAILURE;
        }
    };
    let profile: Profile = match fs::read_to_string(&cli.profile)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(p) => p,
        None => {
            eprintln!(
                "cannot read or parse cost profile {}",
                cli.profile.display()
            );
            return ExitCode::FAILURE;
        }
    };
    if profile.version != 1 {
        eprintln!("unsupported cost profile version {}", profile.version);
        return ExitCode::FAILURE;
    }
    let mut opcode_costs = BTreeMap::new();
    for (k, v) in profile.instruction_costs {
        let parsed = k
            .strip_prefix("0x")
            .map_or_else(|| k.parse::<u8>(), |h| u8::from_str_radix(h, 16));
        match parsed {
            Ok(op) => {
                opcode_costs.insert(op, v);
            }
            Err(_) => {
                eprintln!("invalid instruction opcode {k:?}");
                return ExitCode::FAILURE;
            }
        }
    }
    let bytes = match fs::File::open(&cli.module) {
        Ok(f) => {
            let mut b = Vec::new();
            if f.take(16 * 1024 * 1024 + 1).read_to_end(&mut b).is_err() {
                eprintln!("cannot read module");
                return ExitCode::FAILURE;
            }
            b
        }
        Err(e) => {
            eprintln!("cannot read {}: {e}", cli.module.display());
            return ExitCode::FAILURE;
        }
    };
    let costs = CostModel {
        default: profile.default_instruction_cost,
        opcode_costs,
        host_import_costs: profile.host_import_costs,
    };
    match analyze(
        &bytes,
        &Limits {
            fuel: cli.fuel,
            ..Limits::default()
        },
        &costs,
    ) {
        Ok(report) => {
            if cli.human {
                println!("WebAssembly fuel analysis\nmodule bytes: {}\nfunctions: {} imported, {} defined\nmodule cost: {}\nestimated fuel: {} (limit {}, exceeded: {})",report.module_bytes,report.imported_functions,report.defined_functions,report.module_cost,report.estimated_fuel,report.fuel_limit,report.fuel_limit_exceeded);
                for f in &report.function_costs {
                    println!(
                        "function {}: own {}, calls {}, reachable {:?}",
                        f.index, f.instruction_cost, f.host_call_cost, f.reachable_cost
                    )
                }
                for u in &report.call_graph_uncertainty {
                    println!("uncertainty: {u}")
                }
            } else {
                println!("{}", serde_json::to_string(&report).unwrap_or_default())
            }
            if report.fuel_limit_exceeded {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
fn generate() -> ExitCode {
    let mut args = env::args().skip(2);
    let instructions = args.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(1);
    if instructions as usize > 1_000_000 {
        eprintln!("instruction count exceeds generator bound");
        return ExitCode::FAILURE;
    }
    let mut body = vec![0x00];
    body.extend(std::iter::repeat_n(0x01, instructions as usize));
    body.push(0x0b);
    let mut code = vec![0x01];
    put_leb(body.len() as u32, &mut code);
    code.extend(body);
    let mut module = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a".to_vec();
    put_leb(code.len() as u32, &mut module);
    module.extend(code);
    println!(
        "{}",
        serde_json::json!({"format":"wasm-fuel-meter/synthetic-v1","instruction_count":instructions,"module_hex":module.iter().map(|byte| format!("{byte:02x}")).collect::<String>()})
    );
    ExitCode::SUCCESS
}
fn put_leb(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}
fn args() -> Result<Cli, String> {
    let mut it = env::args().skip(1);
    let module = it.next().ok_or("module path required")?;
    let mut profile = None;
    let mut fuel = 1_000_000;
    let mut human = false;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--profile" => {
                profile = Some(PathBuf::from(it.next().ok_or("--profile requires a path")?))
            }
            "--fuel" => {
                fuel = it
                    .next()
                    .ok_or("--fuel requires a value")?
                    .parse()
                    .map_err(|_| "invalid fuel limit")?
            }
            "--human" => human = true,
            _ => return Err(format!("unknown option {a}")),
        }
    }
    Ok(Cli {
        module: module.into(),
        profile: profile.ok_or("--profile is required")?,
        fuel,
        human,
    })
}
