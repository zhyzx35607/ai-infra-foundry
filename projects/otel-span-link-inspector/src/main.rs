use otel_span_link_inspector::{build_graph, read_jsonl, Graph, Limits};
use std::fs::File;
use std::io::{self, BufReader, Read};

fn main() {
    if let Err(error) = run() {
        eprintln!("otel-span-link-inspector: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut limits = Limits::default();
    let mut json = false;
    let mut input_path = "-".to_owned();
    let mut output_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--input" => input_path = args.next().ok_or("missing input path")?,
            "--output" => output_path = Some(args.next().ok_or("missing output path")?),
            "--max-line-bytes" => limits.max_line_bytes = parse_limit(&mut args, "line bytes")?,
            "--max-records" => limits.max_records = parse_limit(&mut args, "records")?,
            "--max-spans" => limits.max_spans = parse_limit(&mut args, "spans")?,
            "--max-links" => limits.max_total_links = parse_limit(&mut args, "total links")?,
            "--max-links-per-span" => {
                limits.max_links_per_span = parse_limit(&mut args, "links per span")?
            }
            "--max-attributes" => {
                limits.max_attributes_per_link = parse_limit(&mut args, "attributes")?
            }
            "--max-attribute-bytes" => {
                limits.max_attribute_bytes = parse_limit(&mut args, "attribute bytes")?
            }
            "--max-total-attribute-bytes" => {
                limits.max_total_attribute_bytes = parse_limit(&mut args, "total attribute bytes")?
            }
            "-h" | "--help" => {
                println!("Usage: otel-span-link-inspector [--input FILE|-] [--output FILE] [--json] [--max-line-bytes N] [--max-records N] [--max-spans N] [--max-links N] [--max-links-per-span N] [--max-attributes N] [--max-attribute-bytes N] [--max-total-attribute-bytes N] < spans.jsonl");
                return Ok(());
            }
            other => return Err(format!("unknown option: {other}").into()),
        }
    }

    let source: Box<dyn Read> = if input_path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(input_path)?)
    };
    let input = read_jsonl(BufReader::new(source), limits)?;
    let mut graph = build_graph(&input.spans);
    graph.findings.extend(input.diagnostics);
    graph.findings.sort_by(|left, right| {
        (&left.evidence_path, &left.code, &left.message).cmp(&(
            &right.evidence_path,
            &right.code,
            &right.message,
        ))
    });

    if let Some(path) = output_path {
        let mut bytes = serde_json::to_vec_pretty(&graph)?;
        bytes.push(b'\n');
        std::fs::write(path, bytes)?;
    }
    if json {
        serde_json::to_writer_pretty(io::stdout().lock(), &graph)?;
        println!();
    } else {
        print_summary(&graph);
    }
    Ok(())
}

fn parse_limit(
    args: &mut impl Iterator<Item = String>,
    name: &str,
) -> Result<usize, Box<dyn std::error::Error>> {
    let value = args.next().ok_or_else(|| format!("missing {name} limit"))?;
    let parsed = value.parse::<usize>()?;
    if parsed == 0 {
        return Err(format!("{name} limit must be positive").into());
    }
    Ok(parsed)
}

fn print_summary(graph: &Graph) {
    println!("OpenTelemetry span-link graph");
    println!("traces: {}", graph.summary.trace_count);
    println!("spans: {}", graph.summary.span_count);
    println!("parent edges: {}", graph.summary.parent_edge_count);
    println!("link edges: {}", graph.summary.link_edge_count);
    println!("findings: {}", graph.findings.len());
    for trace in &graph.traces {
        println!(
            "trace {}: {} spans, {} parent components, {} roots, {} outgoing links",
            trace.trace_id,
            trace.span_count,
            trace.parent_components,
            trace.root_count,
            trace.outgoing_link_count
        );
    }
    for finding in &graph.findings {
        println!(
            "{} {}: {}",
            finding.code, finding.evidence_path, finding.message
        );
    }
}
