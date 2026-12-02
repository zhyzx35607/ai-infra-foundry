use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    env, fs,
    io::{self, Read},
    process,
};

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_VECTORS: usize = 100_000;
const MAX_DIMENSION: usize = 4096;
const MAX_QUERIES: usize = 10_000;
const MAX_RESULTS: usize = 1_000;
const MAX_SWEEPS: usize = 256;
const MAX_LATENCY_SAMPLES: usize = 1_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    metric: Metric,
    vectors: Vec<Vector>,
    queries: Vec<Vector>,
    sweeps: Vec<Sweep>,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Metric {
    SquaredEuclidean,
    Euclidean,
    Cosine,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vector {
    id: String,
    values: Vec<f64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sweep {
    name: String,
    k: usize,
    results: Vec<QueryResults>,
    latency_us: Vec<f64>,
    index_bytes: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryResults {
    query_id: String,
    ids: Vec<String>,
    error: Option<String>,
}
#[derive(Serialize)]
struct Report {
    metric: Metric,
    query_count: usize,
    sweeps: Vec<SweepReport>,
}
#[derive(Serialize)]
struct SweepReport {
    name: String,
    k: usize,
    recall_at_k: f64,
    neighbor_overlap: f64,
    mean_rank_displacement: f64,
    failures: usize,
    failure_details: Vec<Failure>,
    latency: Latency,
    index_bytes: u64,
    per_query: Vec<QueryReport>,
}
#[derive(Serialize)]
struct Latency {
    samples: usize,
    mean_us: f64,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
}
#[derive(Serialize)]
struct Failure {
    query_id: String,
    reason: String,
}
#[derive(Serialize)]
struct QueryReport {
    query_id: String,
    recall_at_k: f64,
    overlap: usize,
    rank_displacement: f64,
    failure: Option<String>,
}

fn invalid(msg: &str) -> String {
    msg.to_owned()
}
fn validate(i: &Input) -> Result<(), String> {
    if i.vectors.is_empty() {
        return Err(invalid("vectors must not be empty"));
    }
    if i.vectors.len() > MAX_VECTORS || i.queries.len() > MAX_QUERIES || i.sweeps.len() > MAX_SWEEPS
    {
        return Err(invalid("fixture count exceeds limit"));
    }
    if i.sweeps.is_empty() {
        return Err(invalid("sweeps must not be empty"));
    }
    let dim = i.vectors[0].values.len();
    if dim == 0 || dim > MAX_DIMENSION {
        return Err(invalid("dimension outside supported range"));
    }
    let estimated_bytes = (i.vectors.len() + i.queries.len())
        .checked_mul(dim)
        .and_then(|n| n.checked_mul(std::mem::size_of::<f64>()))
        .ok_or_else(|| invalid("vector memory estimate overflow"))?;
    if estimated_bytes > MAX_BYTES {
        return Err(invalid("vectors exceed 64 MiB memory budget"));
    }
    let mut vector_ids = std::collections::HashSet::new();
    for v in &i.vectors {
        if v.id.is_empty() || v.id.len() > 256 || !vector_ids.insert(v.id.clone()) {
            return Err(invalid("empty, oversized, or duplicate identifier"));
        }
        if v.values.len() != dim {
            return Err(invalid("vector dimension mismatch"));
        }
        if v.values.iter().any(|x| !x.is_finite()) {
            return Err(invalid("vector contains non-finite value"));
        }
    }
    let mut query_ids_owned = std::collections::HashSet::new();
    for q in &i.queries {
        if q.id.is_empty() || q.id.len() > 256 || !query_ids_owned.insert(q.id.clone()) {
            return Err(invalid("empty, oversized, or duplicate query identifier"));
        }
        if q.values.len() != dim {
            return Err(invalid("vector dimension mismatch"));
        }
        if q.values.iter().any(|x| !x.is_finite()) {
            return Err(invalid("vector contains non-finite value"));
        }
    }
    let query_ids: std::collections::HashSet<_> = i.queries.iter().map(|q| q.id.as_str()).collect();
    let mut sweep_names = std::collections::HashSet::new();
    for s in &i.sweeps {
        if s.name.is_empty() || s.name.len() > 128 || s.k == 0 || s.k > MAX_RESULTS {
            return Err(invalid("invalid sweep name or k"));
        }
        if !sweep_names.insert(&s.name) {
            return Err(invalid("duplicate sweep name"));
        }
        if s.results.len() != i.queries.len() {
            return Err(invalid("each sweep must contain one result row per query"));
        }
        let mut seen = std::collections::HashSet::new();
        for row in &s.results {
            if !query_ids.contains(row.query_id.as_str()) || !seen.insert(&row.query_id) {
                return Err(invalid("unknown or duplicate query result"));
            }
            if row.ids.len() > s.k
                || row
                    .ids
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != row.ids.len()
            {
                return Err(invalid(
                    "approximate result list exceeds k or has duplicates",
                ));
            }
            if row
                .ids
                .iter()
                .any(|id| !i.vectors.iter().any(|v| &v.id == id))
            {
                return Err(invalid("approximate result references unknown vector"));
            }
        }
        if s.latency_us.len() > MAX_LATENCY_SAMPLES
            || s.latency_us.iter().any(|x| !x.is_finite() || *x < 0.0)
        {
            return Err(invalid("invalid latency sample"));
        }
    }
    Ok(())
}
fn distance(a: &[f64], b: &[f64], metric: Metric) -> f64 {
    match metric {
        Metric::SquaredEuclidean => a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum(),
        Metric::Euclidean => a
            .iter()
            .zip(b)
            .map(|(x, y)| (x - y) * (x - y))
            .sum::<f64>()
            .sqrt(),
        Metric::Cosine => {
            let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let na: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
            let nb: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();
            if na == 0.0 && nb == 0.0 {
                0.0
            } else if na == 0.0 || nb == 0.0 {
                1.0
            } else {
                1.0 - dot / (na * nb)
            }
        }
    }
}
fn exact<'a>(q: &Vector, vectors: &'a [Vector], metric: Metric, k: usize) -> Vec<&'a str> {
    let mut ranked: Vec<_> = vectors
        .iter()
        .map(|v| (distance(&q.values, &v.values, metric), v.id.as_str()))
        .collect();
    ranked.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.1.cmp(b.1))
    });
    ranked.into_iter().take(k).map(|(_, id)| id).collect()
}
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        0.0
    } else {
        sorted[((sorted.len() - 1) as f64 * p).ceil() as usize]
    }
}
fn evaluate(i: &Input) -> Result<Report, String> {
    validate(i)?;
    let mut reports = Vec::new();
    for s in &i.sweeps {
        let rows: std::collections::HashMap<_, _> =
            s.results.iter().map(|r| (r.query_id.as_str(), r)).collect();
        let mut per = Vec::new();
        let mut failures = Vec::new();
        let mut total = 0.0;
        let mut overlap_total = 0usize;
        let mut displacement = 0.0;
        let mut displacement_n = 0usize;
        for q in &i.queries {
            let truth = exact(q, &i.vectors, i.metric, s.k);
            let row = rows[q.id.as_str()];
            let failure = row.error.clone();
            if let Some(reason) = &failure {
                failures.push(Failure {
                    query_id: q.id.clone(),
                    reason: reason.clone(),
                });
            }
            let overlap_ids: std::collections::HashSet<_> =
                row.ids.iter().map(String::as_str).collect();
            let hits: Vec<_> = truth
                .iter()
                .filter(|id| overlap_ids.contains(**id))
                .collect();
            let recall = if truth.is_empty() {
                0.0
            } else {
                hits.len() as f64 / truth.len() as f64
            };
            let mut rank_sum = 0.0;
            for id in &hits {
                let tr = truth.iter().position(|x| x == *id).unwrap();
                let ar = row.ids.iter().position(|x| x == **id).unwrap();
                rank_sum += (tr as isize - ar as isize).unsigned_abs() as f64;
            }
            let rd = if hits.is_empty() {
                0.0
            } else {
                rank_sum / hits.len() as f64
            };
            total += recall;
            overlap_total += hits.len();
            displacement += rank_sum;
            displacement_n += hits.len();
            per.push(QueryReport {
                query_id: q.id.clone(),
                recall_at_k: recall,
                overlap: hits.len(),
                rank_displacement: rd,
                failure,
            });
        }
        let mut lat = s.latency_us.clone();
        lat.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        let n = i.queries.len();
        reports.push(SweepReport {
            name: s.name.clone(),
            k: s.k,
            recall_at_k: if n == 0 { 0.0 } else { total / n as f64 },
            neighbor_overlap: if n == 0 {
                0.0
            } else {
                overlap_total as f64 / (n * s.k) as f64
            },
            mean_rank_displacement: if displacement_n == 0 {
                0.0
            } else {
                displacement / displacement_n as f64
            },
            failures: failures.len(),
            failure_details: failures,
            latency: Latency {
                samples: lat.len(),
                mean_us: if lat.is_empty() {
                    0.0
                } else {
                    lat.iter().sum::<f64>() / lat.len() as f64
                },
                p50_us: percentile(&lat, 0.50),
                p95_us: percentile(&lat, 0.95),
                p99_us: percentile(&lat, 0.99),
            },
            index_bytes: s.index_bytes,
            per_query: per,
        });
    }
    Ok(Report {
        metric: i.metric,
        query_count: i.queries.len(),
        sweeps: reports,
    })
}
fn csv(r: &Report) -> String {
    let mut out=String::from("sweep,k,query_count,recall_at_k,neighbor_overlap,mean_rank_displacement,failures,latency_samples,mean_us,p50_us,p95_us,p99_us,index_bytes\n");
    for s in &r.sweeps {
        out.push_str(&format!(
            "{},{},{},{:.6},{:.6},{:.6},{},{},{:.6},{:.6},{:.6},{:.6},{}\n",
            quote(&s.name),
            s.k,
            r.query_count,
            s.recall_at_k,
            s.neighbor_overlap,
            s.mean_rank_displacement,
            s.failures,
            s.latency.samples,
            s.latency.mean_us,
            s.latency.p50_us,
            s.latency.p95_us,
            s.latency.p99_us,
            s.index_bytes
        ));
    }
    out
}
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().collect();
    if args.len() != 3 {
        return Err("usage: vector-search-recall-evaluator INPUT.json OUTPUT_PREFIX".into());
    }
    let mut bytes = Vec::new();
    if args[1] == "-" {
        io::stdin()
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
    } else {
        if fs::metadata(&args[1]).map_err(|e| e.to_string())?.len() > MAX_BYTES as u64 {
            return Err("input exceeds 64 MiB limit".into());
        }
        bytes = fs::read(&args[1]).map_err(|e| e.to_string())?;
    }
    if bytes.len() > MAX_BYTES {
        return Err("input exceeds 64 MiB limit".into());
    }
    let input: Input = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let report = evaluate(&input)?;
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())? + "\n";
    let csv = csv(&report);
    fs::write(format!("{}.json", args[2]), json).map_err(|e| e.to_string())?;
    fs::write(format!("{}.csv", args[2]), csv).map_err(|e| e.to_string())?;
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Input {
        serde_json::from_str(r#"{"metric":"squared_euclidean","vectors":[{"id":"a","values":[0,0]},{"id":"b","values":[1,0]},{"id":"c","values":[-1,0]}],"queries":[{"id":"q","values":[0,0]}],"sweeps":[{"name":"seeded","k":2,"results":[{"query_id":"q","ids":["a","c"]}],"latency_us":[4,2],"index_bytes":128}]}"#).unwrap()
    }
    #[test]
    fn computes_exact_ties_and_recall() {
        let i = fixture();
        let r = evaluate(&i).unwrap();
        assert_eq!(
            exact(&i.queries[0], &i.vectors, i.metric, 2),
            vec!["a", "b"]
        );
        assert_eq!(r.sweeps[0].recall_at_k, 0.5);
        assert_eq!(r.sweeps[0].per_query[0].overlap, 1);
    }
    #[test]
    fn rejects_dimensions_and_non_finite_values() {
        let mut i = fixture();
        i.vectors[1].values.push(2.0);
        assert!(evaluate(&i).is_err());
        let mut i = fixture();
        i.queries[0].values[0] = f64::INFINITY;
        assert!(evaluate(&i).is_err());
    }
    #[test]
    fn permits_duplicate_vectors_but_rejects_duplicate_ids() {
        let mut i = fixture();
        i.vectors[2].values = i.vectors[1].values.clone();
        assert!(evaluate(&i).is_ok());
        i.vectors[2].id = i.vectors[1].id.clone();
        assert!(evaluate(&i).is_err());
    }
    #[test]
    fn handles_empty_queries_and_deterministic_output() {
        let mut i = fixture();
        i.queries.clear();
        i.sweeps[0].results.clear();
        let a = serde_json::to_vec(&evaluate(&i).unwrap()).unwrap();
        let b = serde_json::to_vec(&evaluate(&i).unwrap()).unwrap();
        assert_eq!(a, b);
        assert_eq!(evaluate(&i).unwrap().sweeps[0].recall_at_k, 0.0);
    }
}
