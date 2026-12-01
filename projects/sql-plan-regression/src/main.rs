use sql_plan_regression::{compare, fingerprint, parse, Options};
use std::{collections::BTreeSet, env, fs, process};

fn main() {
    if let Err(error) = run() { eprintln!("sql-plan-regression: {error}"); process::exit(2); }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut before = None; let mut after = None; let mut threshold = 0.0; let mut volatile = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--before" => before = args.next(), "--after" => after = args.next(),
            "--cost-threshold" => threshold = args.next().ok_or("missing threshold")?.parse().map_err(|_| "invalid threshold")?,
            "--volatile" => volatile = args.next(),
            "--help" | "-h" => { println!("Usage: sql-plan-regression --before PLAN.json --after PLAN.json [--cost-threshold N] [--volatile field,...]\nPlan schema: {{\"operator\": string, \"relation\": string?, \"cost\": number?, \"children\": [nodes], plus arbitrary attributes. PostgreSQL-style Node Type/Relation Name/Total Cost/Plans are also accepted."); return Ok(()); }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    let before_path = before.ok_or("--before is required")?; let after_path = after.ok_or("--after is required")?;
    let mut options = Options { cost_delta_threshold: threshold, ..Options::default() };
    if let Some(fields) = volatile { options.volatile_fields = fields.split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect::<BTreeSet<_>>(); }
    let a = parse(&fs::read_to_string(before_path).map_err(|e| e.to_string())?, &options)?;
    let b = parse(&fs::read_to_string(after_path).map_err(|e| e.to_string())?, &options)?;
    let diagnostics = compare(&a,&b,&options);
    let output = serde_json::json!({"before_fingerprint":fingerprint(&a,&options),"after_fingerprint":fingerprint(&b,&options),"equivalent":fingerprint(&a,&options)==fingerprint(&b,&options),"diagnostics":diagnostics.iter().map(|d| serde_json::json!({"kind":d.kind,"path":d.path,"before":d.before,"after":d.after})).collect::<Vec<_>>()});
    println!("{}", serde_json::to_string_pretty(&output).unwrap());
    Ok(())
}
