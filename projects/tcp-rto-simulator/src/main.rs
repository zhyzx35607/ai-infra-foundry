use std::{
    env, fs,
    io::{self, Read},
    process,
};
use tcp_rto_simulator::{parse, simulate, MAX_SCENARIO_BYTES};
fn main() {
    if let Err(e) = run() {
        eprintln!("tcp-rto-simulator: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = None;
    let mut timeline = true;
    let args = env::args().skip(1);
    for a in args {
        match a.as_str() {
            "--timeline" => timeline = true,
            "--no-timeline" => timeline = false,
            "-h" | "--help" => {
                println!("Usage: tcp-rto-simulator [--timeline|--no-timeline] [SCENARIO.json]\nReads bounded JSON from FILE or stdin and prints deterministic JSON.");
                return Ok(());
            }
            _ if path.is_none() => path = Some(a),
            _ => return Err("unexpected argument".into()),
        }
    }
    let mut input = String::new();
    if let Some(p) = path {
        input = fs::read_to_string(p)?;
    } else {
        io::stdin()
            .take((MAX_SCENARIO_BYTES + 1) as u64)
            .read_to_string(&mut input)?;
    }
    let scenario = parse(&input)?;
    let report = simulate(&scenario)?;
    let output = serde_json::json!({"version":1,"flows":report.flows.iter().map(|f|serde_json::json!({"id":f.id,"transmissions":f.transmissions,"timeouts":f.timeouts,"spurious_timeouts":f.spurious_timeouts,"srtt_ms":f.srtt_ms,"rttvar_ms":f.rttvar_ms,"final_rto_ms":f.final_rto_ms})).collect::<Vec<_>>(),"timeline":if timeline{report.timeline}else{Vec::new()}});
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
