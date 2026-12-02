use retrieval_coverage_analyzer::{analyze, Report, MAX_INPUT_BYTES};
use std::fs::File;
use std::io::{self, Read, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut k = 10usize;
    let mut input_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--k" => {
                k = args
                    .next()
                    .ok_or("--k requires a positive integer")?
                    .parse()?
            }
            "--help" | "-h" => {
                println!("Usage: retrieval-coverage-analyzer [--k N] [JSONL_FILE]\nReads query, passage, judgment, and baseline JSONL records. Use - for stdin.");
                return Ok(());
            }
            "-" => input_path = Some(arg),
            path if path.starts_with('-') => return Err(format!("unknown option: {path}").into()),
            path => {
                if input_path.replace(path.to_owned()).is_some() {
                    return Err("only one input file is allowed".into());
                }
            }
        }
    }
    let input: Box<dyn Read> = match input_path.as_deref() {
        Some("-") | None => Box::new(io::stdin()),
        Some(path) => Box::new(File::open(path)?),
    };
    let mut bytes = Vec::new();
    input
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {} byte limit", MAX_INPUT_BYTES).into());
    }
    let report = analyze(bytes.as_slice(), k)?;
    let stdout = io::stdout();
    let mut output = io::BufWriter::new(stdout.lock());
    writeln!(output, "{}", serde_json::to_string(&report)?)?;
    write_summary(&mut output, &report)?;
    Ok(())
}

fn write_summary(mut output: impl Write, report: &Report) -> io::Result<()> {
    writeln!(
        output,
        "Summary: {} queries, {} clusters, k={}",
        report.queries.len(),
        report.clusters.len(),
        report.k
    )?;
    for cluster_name in &report.gap_ranking {
        if let Some(cluster) = report.clusters.iter().find(|c| &c.cluster == cluster_name) {
            writeln!(
                output,
                "gap {} queries={} recall={:.3} facets={:.3} redundancy={:.3}",
                cluster.cluster,
                cluster.query_count,
                cluster.mean_recall_at_k,
                cluster.mean_facet_coverage,
                cluster.mean_redundancy
            )?;
        }
    }
    for cluster_name in &report.regression_ranking {
        if let Some(cluster) = report.clusters.iter().find(|c| &c.cluster == cluster_name) {
            writeln!(
                output,
                "regression {} mean_drop={:.3}",
                cluster.cluster,
                cluster.mean_regression.unwrap_or_default()
            )?;
        }
    }
    Ok(())
}
