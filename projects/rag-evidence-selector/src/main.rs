use rag_evidence_selector::{select, Passage, Request};
use serde::Serialize;
use std::io::{self, BufRead, Write};

#[derive(Serialize)]
struct Benchmark { seed: u64, policies: Vec<PolicyResult> }
#[derive(Serialize)]
struct PolicyResult { policy: String, tokens_used: u64, coverage_fraction: f64, selected_ids: Vec<String> }

fn run_benchmark(seed: u64) -> Result<Benchmark, Box<dyn std::error::Error>> {
    let mut state = seed;
    let mut next = || { state = state.wrapping_mul(6364136223846793005).wrapping_add(1); state };
    let subtopics: Vec<_> = (0..8).map(|i| format!("topic-{i}")).collect();
    let mut passages = Vec::new();
    for i in 0..40 {
        let mut coverage = std::collections::BTreeMap::new();
        for topic in &subtopics { let value = (next() % 101) as f64 / 100.0; if value > 0.72 { coverage.insert(topic.clone(), value); } }
        passages.push(Passage { id: format!("p-{i:02}"), text: format!("synthetic passage {i}"), relevance: (next() % 101) as f64 / 100.0, token_cost: (next() % 12 + 1) as u32, coverage });
    }
    let greedy_request = Request { subtopics: subtopics.clone(), passages: passages.clone(), token_budget: 24, redundancy_penalty: 0.3 };
    let greedy = select(&greedy_request)?;
    let mut ranked = passages;
    ranked.sort_by(|a, b| b.relevance.partial_cmp(&a.relevance).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.id.cmp(&b.id)));
    let relevance_first = select(&Request { subtopics: subtopics.clone(), passages: ranked, token_budget: 24, redundancy_penalty: 0.0 })?;
    let fraction = |coverage: &std::collections::BTreeMap<String, f64>| coverage.values().sum::<f64>() / subtopics.len() as f64;
    Ok(Benchmark { seed, policies: vec![PolicyResult { policy: "coverage_greedy".into(), tokens_used: greedy.tokens_used, coverage_fraction: fraction(&greedy.coverage), selected_ids: greedy.selected_ids }, PolicyResult { policy: "relevance_first".into(), tokens_used: relevance_first.tokens_used, coverage_fraction: fraction(&relevance_first.coverage), selected_ids: relevance_first.selected_ids }] })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "benchmark") {
        let seed = args.get(2).map(|v| v.parse()).transpose()?.unwrap_or(524_u64);
        println!("{}", serde_json::to_string(&run_benchmark(seed)?)?);
        return Ok(());
    }
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() { continue; }
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(request) => match select(&request) { Ok(result) => serde_json::to_value(result)?, Err(error) => serde_json::json!({"error": error.to_string()}) },
            Err(error) => serde_json::json!({"error": error.to_string()}),
        };
        writeln!(stdout, "{}", response)?;
    }
    Ok(())
}
