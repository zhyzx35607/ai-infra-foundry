use inference_admission_controller::*;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
};

#[derive(Deserialize)]
struct Input {
    budgets: BTreeMap<String, TenantBudget>,
    capacity: Capacity,
    #[serde(default = "default_policy")]
    policy: QueuePolicy,
    requests: Vec<Request>,
}

fn default_policy() -> QueuePolicy {
    QueuePolicy::Queue
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let input: Input = serde_json::from_str(&lines.next().ok_or("missing workload header")??)?;
    let controller = Controller::new(input.budgets, input.capacity, input.policy);
    let mut outcomes = Vec::new();
    for request in input.requests {
        let request_id = request.id.clone();
        let decision = controller.admit(request);
        outcomes.push(serde_json::json!({"request_id": request_id, "outcome": decision}));
    }
    for line in lines {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let operation: serde_json::Value = serde_json::from_str(&line)?;
        let id = operation["reservation_id"]
            .as_u64()
            .ok_or("reservation_id required")?;
        let transitioned = match operation["op"].as_str().ok_or("op required")? {
            "cancel" => controller.cancel(id),
            "complete" => {
                controller.complete(id, operation["generated_tokens"].as_u64().unwrap_or(0))
            }
            _ => return Err("unknown operation".into()),
        };
        outcomes.push(serde_json::json!({"reservation_id": id, "transitioned": transitioned}));
    }
    let mut output = io::BufWriter::new(io::stdout().lock());
    for outcome in outcomes {
        serde_json::to_writer(&mut output, &outcome)?;
        writeln!(output)?;
    }
    writeln!(
        output,
        "{}",
        serde_json::json!({"utilization": controller.utilization()})
    )?;
    Ok(())
}
