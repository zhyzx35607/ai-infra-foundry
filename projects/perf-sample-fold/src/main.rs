use perf_sample_fold::{parse, Aggregator, Filter, Limits};
use std::io::{self, BufReader};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("generate") {
        let count = args
            .get(2)
            .and_then(|x| x.parse::<usize>().ok())
            .unwrap_or(10000);
        let mut out = io::BufWriter::new(io::stdout());
        for i in 0..count {
            use std::io::Write;
            writeln!(
                out,
                "{} {} cycles 1 main;worker{};leaf",
                i % 8,
                i % 64,
                i % 16
            )?
        }
        return Ok(());
    }
    let format = args.get(1).map(String::as_str).unwrap_or("collapsed");
    if format != "collapsed" && format != "json" {
        return Err(format!("unknown format: {format}").into());
    }
    let (samples, errors) = parse(BufReader::new(io::stdin().lock()), &Limits::default());
    for e in errors {
        eprintln!("line {}: {}", e.line, e.message)
    }
    let agg = Aggregator::from_samples(&samples, &Filter::default(), true);
    match format {
        "json" => agg.json(io::stdout().lock())?,
        _ => agg.collapsed(io::stdout().lock())?,
    }
    eprintln!("samples={} folded_weight={}", samples.len(), agg.total());
    Ok(())
}
