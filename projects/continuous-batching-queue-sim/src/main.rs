use continuous_batching_queue_sim::{builtin, simulate, Workload};
use serde::Deserialize;
use std::error::Error;

#[derive(Deserialize)]
#[serde(untagged)]
enum Input { Workload(Workload), Sweep(Sweep) }
#[derive(Deserialize)]
struct Sweep { base: Workload, step_token_budgets: Vec<u32> }

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let workload = if args.first().map(String::as_str) == Some("--input") {
        let path = args.get(1).ok_or("--input requires a JSON file")?;
        let input: Input = serde_json::from_reader(std::fs::File::open(path)?)?;
        match input { Input::Workload(w) => w, Input::Sweep(s) => {
            for budget in s.step_token_budgets { let mut w=s.base.clone(); for p in &mut w.policies { p.step_token_budget=budget; }
                print_results(&w)?; }
            return Ok(());
        }}
    } else { builtin() };
    print_results(&workload)
}

fn print_results(w: &Workload) -> Result<(), Box<dyn Error>> {
    let results = w.policies.iter().map(|p| simulate(&w.requests,p)).collect::<Result<Vec<_>,_>>()?;
    println!("{}",serde_json::to_string(&serde_json::json!({"seed":w.seed,"results":results}))?);
    Ok(())
}
