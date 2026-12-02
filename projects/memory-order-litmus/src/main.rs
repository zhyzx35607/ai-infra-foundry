use memory_order_litmus::{explore, parse, report, Limits, Model};
use std::{env, fs, process};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut model = Model::Tso;
    let mut limit = 100_000usize;
    let mut input = None;
    let mut inline = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--model" => {
                model = match args.next().as_deref() {
                    Some("tso") => Model::Tso,
                    Some("sc") => Model::Sc,
                    _ => return Err("--model expects tso or sc".into()),
                }
            }
            "--max-states" => limit = args.next().ok_or("missing state limit")?.parse()?,
            "--inline" => {
                if input.is_some() {
                    return Err("input source specified more than once".into());
                }
                inline = true;
                input = Some(args.next().ok_or("missing inline source")?)
            }
            _ if input.is_none() => input = Some(fs::read_to_string(a)?),
            _ => return Err(format!("unexpected argument {a}").into()),
        }
    }
    let source = input.ok_or(
        "usage: memory-order-litmus [--model tso|sc] [--max-states N] FILE | --inline SOURCE",
    )?;
    if inline && source.is_empty() {
        return Err("inline source must not be empty".into());
    }
    let p = parse(&source)?;
    let result = explore(&p, model, &Limits { max_states: limit })?;
    print!("{}", report(&p, model, &result));
    Ok(())
}
