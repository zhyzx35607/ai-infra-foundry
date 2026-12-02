use otel_spanlink_reconstructor::{
    ingest, Config, Reconstruction, ResourceSpans, ScopeSpans, Span, SpanAttribution, SpanLink,
    TraceDocument,
};
use std::fs::File;
use std::io::{BufReader, Write};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("reconstruct") if args.len() >= 2 => {
            let config = Config { clock_skew_tolerance_ns: option(&args, "--skew-ns", 2_000_000)?, ..Config::default() };
            let result = ingest(BufReader::new(File::open(&args[1])?), config)?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Some("generate") if args.len() >= 2 => {
            let count: usize = args[1].parse()?;
            if count == 0 || count > Config::default().max_spans { return Err("span count must be in 1..=100000".into()); }
            serde_json::to_writer_pretty(std::io::stdout(), &synthetic(count))?;
            println!();
        }
        Some("benchmark") => benchmark(option(&args, "--sizes", "100,1000,10000".to_string())?)?,
        _ => return Err("usage: otel-spanlink-reconstructor reconstruct TRACE.json [--skew-ns N] | generate SPANS | benchmark [--sizes N,N,...]".into()),
    }
    Ok(())
}

fn option<T: std::str::FromStr>(
    args: &[String],
    key: &str,
    default: T,
) -> Result<T, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    match args.iter().position(|arg| arg == key) {
        Some(i) => Ok(args.get(i + 1).ok_or("missing option value")?.parse()?),
        None => Ok(default),
    }
}

fn synthetic(count: usize) -> TraceDocument {
    let trace = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let spans = (0..count)
        .map(|i| Span {
            trace_id: trace.into(),
            span_id: format!("{:016x}", i + 1),
            parent_span_id: if i == 0 {
                String::new()
            } else {
                format!("{:016x}", i)
            },
            name: format!("synthetic-{i}"),
            start_ns: (i as u64) * 20,
            end_ns: (i as u64) * 20 + 10,
            links: if i > 1 && i % 17 == 0 {
                vec![SpanLink {
                    trace_id: trace.into(),
                    span_id: format!("{:016x}", i),
                }]
            } else {
                Vec::new()
            },
            status: None,
        })
        .collect();
    TraceDocument {
        resource_spans: vec![ResourceSpans {
            scope_spans: vec![ScopeSpans { spans }],
        }],
    }
}

fn benchmark(sizes: String) -> Result<(), Box<dyn std::error::Error>> {
    let mut rows = Vec::new();
    for size in sizes.split(',') {
        let count: usize = size.parse()?;
        if count == 0 || count > Config::default().max_spans {
            return Err("benchmark size out of bounds".into());
        }
        let input = serde_json::to_vec(&synthetic(count))?;
        let started = Instant::now();
        let result: Reconstruction = ingest(input.as_slice(), Config::default())?;
        let elapsed = started.elapsed();
        let estimated_output_bytes = result.spans.iter().map(attribution_bytes).sum::<usize>();
        let estimated_peak_bytes = input.capacity() * 2
            + count
                * (std::mem::size_of::<Span>()
                    + 4 * std::mem::size_of::<usize>()
                    + 3 * std::mem::size_of::<u64>())
            + estimated_output_bytes;
        rows.push(serde_json::json!({"spans":count,"input_bytes":input.len(),"elapsed_ns":elapsed.as_nanos(),"spans_per_second":(count as f64 / elapsed.as_secs_f64()) as u64,"estimated_peak_bytes":estimated_peak_bytes}));
    }
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    serde_json::to_writer_pretty(&mut out, &rows)?;
    writeln!(out)?;
    Ok(())
}
fn attribution_bytes(span: &SpanAttribution) -> usize {
    std::mem::size_of::<SpanAttribution>()
        + span.span_id.capacity()
        + span.name.capacity()
        + span.edges.capacity()
            * std::mem::size_of::<otel_spanlink_reconstructor::EdgeExplanation>()
        + span
            .edges
            .iter()
            .map(|edge| {
                edge.from_span_id.capacity() + edge.to_span_id.capacity() + edge.kind.capacity()
            })
            .sum::<usize>()
}
