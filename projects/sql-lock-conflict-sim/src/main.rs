use sql_lock_conflict_sim::{Action, Workload};
use std::{
    env,
    fs::File,
    io::{BufRead, BufReader},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = env::args().skip(1).collect();
    match a.first().map(String::as_str){Some("run") if a.len()==2=>{let w=read(&a[1])?;println!("{}",serde_json::to_string(&w.simulate()?)?);},Some("generate") if a.len()==4=>{let seed:u64=a[2].parse()?;let mut v:serde_json::Value=serde_json::from_str(&std::fs::read_to_string(&a[3])?)?;v["seed"]=seed.into();let w:Workload=serde_json::from_value(v)?;println!("{}",serde_json::to_string(&w.simulate()?)?);},_=>return Err("usage: sql-lock-conflict-sim run <schedule.jsonl> | generate <ignored> <seed> <workload.json>".into())}
    Ok(())
}
fn read(path: &str) -> Result<Workload, Box<dyn std::error::Error>> {
    let mut root = serde_json::Map::new();
    let mut actions = Vec::new();
    for (i, line) in BufReader::new(File::open(path)?).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", i + 1))?;
        if v.get("type").is_some() {
            actions.push(serde_json::from_value::<Action>(v)?)
        } else if let Some(m) = v.as_object() {
            root.extend(m.clone())
        }
    }
    root.insert(
        "actions".into(),
        serde_json::Value::Array(
            actions
                .into_iter()
                .map(serde_json::to_value)
                .collect::<Result<_, _>>()?,
        ),
    );
    Ok(serde_json::from_value(serde_json::Value::Object(root))?)
}
