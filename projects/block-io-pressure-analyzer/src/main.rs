use serde::Deserialize;
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader},
    process,
};

const MAX_LINE: usize = 64 * 1024;
const MAX_RECORDS: usize = 1_000_000;

#[derive(Debug, Deserialize, Clone)]
struct Request {
    arrival_ns: u64,
    size_bytes: u64,
    op: String,
    #[serde(default)]
    service_ns: Option<u64>,
    #[serde(default)]
    completion_ns: Option<u64>,
}
#[derive(Debug, Deserialize)]
struct Profile {
    name: String,
    queues: usize,
    bandwidth_bytes_per_sec: f64,
    overhead_ns: u64,
}
#[derive(Debug, PartialEq)]
struct ResultRow {
    name: String,
    throughput: f64,
    utilization: f64,
    mean_ns: f64,
    p50: u64,
    p95: u64,
    p99: u64,
    max_depth: usize,
    bottleneck: &'static str,
}

fn read_trace(path: &str) -> Result<Vec<Request>, String> {
    let input: Box<dyn BufRead> = if path == "-" {
        Box::new(BufReader::new(io::stdin()))
    } else {
        Box::new(BufReader::new(File::open(path).map_err(|e| e.to_string())?))
    };
    let mut out = Vec::new();
    for (n, line) in input.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.len() > MAX_LINE {
            return Err(format!("line {} exceeds {} bytes", n + 1, MAX_LINE));
        }
        if line.trim().is_empty() {
            continue;
        }
        if out.len() >= MAX_RECORDS {
            return Err("record limit exceeded".into());
        }
        let r: Request = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", n + 1))?;
        if r.op != "read" && r.op != "write" && r.op != "flush" {
            return Err(format!("line {}: op must be read, write, or flush", n + 1));
        }
        if r.size_bytes == 0 {
            return Err(format!("line {}: size_bytes must be positive", n + 1));
        }
        if r.completion_ns.is_some() && r.service_ns.is_some() {
            return Err(format!(
                "line {}: specify service_ns or completion_ns, not both",
                n + 1
            ));
        }
        if r.completion_ns.is_some_and(|c| c < r.arrival_ns) {
            return Err(format!("line {}: completion precedes arrival", n + 1));
        }
        out.push(r);
    }
    out.sort_by_key(|r| r.arrival_ns);
    Ok(out)
}
fn simulate(reqs: &[Request], p: &Profile) -> ResultRow {
    let q = p.queues.max(1);
    let mut free = vec![0u64; q];
    let (mut lats, mut total_service, mut max_depth) = (Vec::new(), 0u64, 0usize);
    let mut outstanding = Vec::new();
    for r in reqs {
        let idx = free
            .iter()
            .enumerate()
            .min_by_key(|(_, t)| *t)
            .map(|(i, _)| i)
            .unwrap();
        let start = r.arrival_ns.max(free[idx]);
        let service = r
            .service_ns
            .unwrap_or_else(|| {
                ((r.size_bytes as f64 / p.bandwidth_bytes_per_sec.max(1.0)) * 1e9) as u64
            })
            .saturating_add(p.overhead_ns);
        let finish = r
            .completion_ns
            .unwrap_or_else(|| start.saturating_add(service));
        // Completion timestamps are treated as observed service completion, retaining their recorded latency.
        let effective_service = if r.completion_ns.is_some() {
            finish.saturating_sub(start)
        } else {
            service
        };
        lats.push(finish.saturating_sub(r.arrival_ns));
        total_service = total_service.saturating_add(effective_service);
        free[idx] = finish;
        outstanding.retain(|&done| done > r.arrival_ns);
        outstanding.push(finish);
        max_depth = max_depth.max(outstanding.len());
    }
    let start = reqs.first().map_or(0, |r| r.arrival_ns);
    let end = free.iter().copied().max().unwrap_or(start);
    let elapsed = end.saturating_sub(start);
    lats.sort_unstable();
    let pct = |n: usize| {
        if lats.is_empty() {
            0
        } else {
            lats[((lats.len() - 1) * n).div_ceil(100)]
        }
    };
    let p95 = pct(95);
    let utilization = if elapsed == 0 {
        0.0
    } else {
        (total_service as f64 / (elapsed as f64 * q as f64)).min(1.0)
    };
    let throughput = if elapsed == 0 {
        0.0
    } else {
        reqs.len() as f64 * 1e9 / elapsed as f64
    };
    let mean_ns = if lats.is_empty() {
        0.0
    } else {
        lats.iter().map(|x| *x as f64).sum::<f64>() / lats.len() as f64
    };
    ResultRow {
        name: p.name.clone(),
        throughput,
        utilization,
        mean_ns,
        p50: pct(50),
        p95,
        p99: pct(99),
        max_depth: if reqs.is_empty() { 0 } else { max_depth },
        bottleneck: if utilization >= 0.9 {
            "device service capacity"
        } else if mean_ns > 0.0 && p95 as f64 > mean_ns * 2.0 {
            "service-time variance or bursts"
        } else {
            "arrival concurrency"
        },
    }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let a: Vec<String> = env::args().collect();
    if a.len() != 3 {
        return Err(format!(
            "usage: {} TRACE.jsonl PROFILES.json (TRACE may be - for stdin)",
            a[0]
        ));
    }
    let trace = read_trace(&a[1])?;
    let profiles: Vec<Profile> =
        serde_json::from_reader(File::open(&a[2]).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if profiles.is_empty() {
        return Err("at least one profile is required".into());
    }
    for p in profiles {
        if !p.bandwidth_bytes_per_sec.is_finite() || p.bandwidth_bytes_per_sec <= 0.0 {
            return Err(format!("profile {} has invalid bandwidth", p.name));
        }
        let r = simulate(&trace, &p);
        println!(
            "{}",
            serde_json::json!({"scenario":r.name,"requests":trace.len(),"throughput_iops":r.throughput,"utilization":r.utilization,"mean_latency_ns":r.mean_ns,"p50_ns":r.p50,"p95_ns":r.p95,"p99_ns":r.p99,"max_queue_depth":r.max_depth,"bottleneck":r.bottleneck})
        );
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_and_saturation_increases_latency() {
        let mk = |arrival| Request {
            arrival_ns: arrival,
            size_bytes: 4096,
            op: "read".into(),
            service_ns: Some(100),
            completion_ns: None,
        };
        let p = Profile {
            name: "one".into(),
            queues: 1,
            bandwidth_bytes_per_sec: 1e9,
            overhead_ns: 0,
        };
        let sparse = simulate(&[mk(0), mk(200)], &p);
        let dense = simulate(&[mk(0), mk(1)], &p);
        assert!(dense.mean_ns > sparse.mean_ns);
        assert_eq!(dense.p99, 199);
        assert_eq!(dense, simulate(&[mk(0), mk(1)], &p));
    }
}
