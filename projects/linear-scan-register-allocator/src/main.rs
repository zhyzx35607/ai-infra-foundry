use std::env;
use std::process;

use linear_scan_register_allocator::allocator::allocate;
use linear_scan_register_allocator::bytecode::{execute_bytecode, validate_bytecode};
use linear_scan_register_allocator::generator::generate;
use linear_scan_register_allocator::ir::{execute, ExecutionOutcome};

const DEFAULT_SEED: u64 = 48;
const DEFAULT_PROGRAMS: usize = 100;
const DEFAULT_REGISTERS: &[usize] = &[2, 3, 4, 8];
const EXECUTION_FUEL: u64 = 100_000;

#[derive(Debug)]
struct Options {
    seed: u64,
    programs: usize,
    registers: Vec<usize>,
    json: bool,
}

#[derive(Default)]
struct BudgetSummary {
    registers: usize,
    comparisons: usize,
    returned: usize,
    fuel_exhausted: usize,
    spill_slots: usize,
    register_reads: u64,
    register_writes: u64,
    spill_loads: u64,
    spill_stores: u64,
}

fn main() {
    let result = run();
    if let Err(message) = result {
        eprintln!("error: {message}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        return Err(usage().to_owned());
    };
    if command == "--help" || command == "-h" || command == "help" {
        println!("{}", usage());
        return Ok(());
    }
    if command != "verify" {
        return Err(format!("unknown command {command:?}\n{}", usage()));
    }

    let options = parse_options(args)?;
    let generated = generate(options.seed, options.programs);
    let mut summaries = Vec::with_capacity(options.registers.len());
    for &registers in &options.registers {
        let mut summary = BudgetSummary {
            registers,
            ..BudgetSummary::default()
        };
        for (program_index, generated_program) in generated.iter().enumerate() {
            let lowered = allocate(&generated_program.program, registers).map_err(|error| {
                format!(
                    "program {program_index}, register budget {registers}: allocation failed: {error}"
                )
            })?;
            validate_bytecode(&lowered).map_err(|error| {
                format!(
                    "program {program_index}, register budget {registers}: invalid lowered bytecode: {error}"
                )
            })?;

            let original = execute(
                &generated_program.program,
                &generated_program.inputs,
                EXECUTION_FUEL,
            );
            let machine = execute_bytecode(&lowered, &generated_program.inputs, EXECUTION_FUEL);
            ensure_successful_execution(program_index, registers, &original.outcome, "source")?;
            ensure_successful_execution(program_index, registers, &machine.outcome, "bytecode")?;
            ensure_equivalent(
                program_index,
                registers,
                &original.outcome,
                &machine.outcome,
            )?;

            summary.comparisons += 1;
            summary.spill_slots += lowered.spill_slots;
            summary.register_reads += machine.traffic.register_reads;
            summary.register_writes += machine.traffic.register_writes;
            summary.spill_loads += machine.traffic.spill_loads;
            summary.spill_stores += machine.traffic.spill_stores;
            match machine.outcome {
                ExecutionOutcome::Returned(_) => summary.returned += 1,
                ExecutionOutcome::FuelExhausted => summary.fuel_exhausted += 1,
                _ => unreachable!("failed outcomes were rejected above"),
            }
        }
        summaries.push(summary);
    }

    if options.json {
        print_json(options.seed, options.programs, &summaries);
    } else {
        print_human(options.seed, options.programs, &summaries);
    }
    Ok(())
}

fn parse_options(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut seed = DEFAULT_SEED;
    let mut programs = DEFAULT_PROGRAMS;
    let mut registers = DEFAULT_REGISTERS.to_vec();
    let mut json = false;
    let mut args = args;

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--seed" => {
                let value = args.next().ok_or("--seed requires an integer")?;
                seed = value
                    .parse()
                    .map_err(|_| format!("invalid seed {value:?}; expected an unsigned integer"))?;
            }
            "--programs" => {
                let value = args.next().ok_or("--programs requires an integer")?;
                programs = value.parse().map_err(|_| {
                    format!("invalid program count {value:?}; expected a positive integer")
                })?;
                if programs == 0 {
                    return Err("--programs must be greater than zero".to_owned());
                }
            }
            "--registers" => {
                let value = args
                    .next()
                    .ok_or("--registers requires a comma-separated list")?;
                registers = value
                    .split(',')
                    .map(|part| {
                        let count = part.trim().parse::<usize>().map_err(|_| {
                            format!("invalid register budget {part:?}; expected positive integers")
                        })?;
                        if count < 2 {
                            return Err(format!(
                                "register budget {count} is invalid; at least two are required"
                            ));
                        }
                        Ok(count)
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                if registers.is_empty() {
                    return Err("--registers must contain at least one budget".to_owned());
                }
            }
            "--json" => json = true,
            "--help" | "-h" => {
                println!("{}", usage());
                process::exit(0);
            }
            unknown => return Err(format!("unknown option {unknown:?}\n{}", usage())),
        }
    }

    Ok(Options {
        seed,
        programs,
        registers,
        json,
    })
}

fn ensure_successful_execution(
    program_index: usize,
    registers: usize,
    outcome: &ExecutionOutcome,
    representation: &str,
) -> Result<(), String> {
    match outcome {
        ExecutionOutcome::Returned(_) | ExecutionOutcome::FuelExhausted => Ok(()),
        other => Err(format!(
            "program {program_index}, register budget {registers}: {representation} execution failed: {other:?}"
        )),
    }
}

fn ensure_equivalent(
    program_index: usize,
    registers: usize,
    original: &ExecutionOutcome,
    lowered: &ExecutionOutcome,
) -> Result<(), String> {
    let statuses_match = original.termination_kind() == lowered.termination_kind();
    let values_match = match (original, lowered) {
        (ExecutionOutcome::Returned(left), ExecutionOutcome::Returned(right)) => left == right,
        (ExecutionOutcome::FuelExhausted, ExecutionOutcome::FuelExhausted) => true,
        _ => false,
    };
    if statuses_match && values_match {
        Ok(())
    } else {
        Err(format!(
            "program {program_index}, register budget {registers}: source outcome {original:?} differs from bytecode outcome {lowered:?}"
        ))
    }
}

fn print_json(seed: u64, programs: usize, summaries: &[BudgetSummary]) {
    let comparisons: usize = summaries.iter().map(|summary| summary.comparisons).sum();
    let returned: usize = summaries.iter().map(|summary| summary.returned).sum();
    let fuel_exhausted: usize = summaries.iter().map(|summary| summary.fuel_exhausted).sum();
    let register_reads: u64 = summaries.iter().map(|summary| summary.register_reads).sum();
    let register_writes: u64 = summaries
        .iter()
        .map(|summary| summary.register_writes)
        .sum();
    let spill_loads: u64 = summaries.iter().map(|summary| summary.spill_loads).sum();
    let spill_stores: u64 = summaries.iter().map(|summary| summary.spill_stores).sum();
    let spill_slots: usize = summaries.iter().map(|summary| summary.spill_slots).sum();

    print!(
        "{{\"seed\":{seed},\"programs\":{programs},\"fuel_limit\":{EXECUTION_FUEL},\"registers\":["
    );
    for (index, summary) in summaries.iter().enumerate() {
        if index != 0 {
            print!(",");
        }
        print!("{}", summary.registers);
    }
    print!(
        "],\"comparisons\":{comparisons},\"returned\":{returned},\"fuel_exhausted\":{fuel_exhausted},\"spill_slots\":{spill_slots},\"traffic\":{{\"register_reads\":{register_reads},\"register_writes\":{register_writes},\"spill_loads\":{spill_loads},\"spill_stores\":{spill_stores}}},\"by_registers\":["
    );
    for (index, summary) in summaries.iter().enumerate() {
        if index != 0 {
            print!(",");
        }
        print!(
            "{{\"registers\":{},\"comparisons\":{},\"returned\":{},\"fuel_exhausted\":{},\"spill_slots\":{},\"traffic\":{{\"register_reads\":{},\"register_writes\":{},\"spill_loads\":{},\"spill_stores\":{}}}}}",
            summary.registers,
            summary.comparisons,
            summary.returned,
            summary.fuel_exhausted,
            summary.spill_slots,
            summary.register_reads,
            summary.register_writes,
            summary.spill_loads,
            summary.spill_stores,
        );
    }
    println!("]}}");
}

fn print_human(seed: u64, programs: usize, summaries: &[BudgetSummary]) {
    println!("verified {programs} programs (seed {seed}, fuel limit {EXECUTION_FUEL})");
    for summary in summaries {
        println!(
            "{} regs: {} comparisons, {} returned, {} fuel exhausted, {} spill slots, {} loads, {} stores",
            summary.registers,
            summary.comparisons,
            summary.returned,
            summary.fuel_exhausted,
            summary.spill_slots,
            summary.spill_loads,
            summary.spill_stores,
        );
    }
}

fn usage() -> &'static str {
    "Usage: linear-scan-register-allocator verify [--seed N] [--programs N] [--registers 2,3,4,8] [--json]\n       linear-scan-register-allocator --help"
}
