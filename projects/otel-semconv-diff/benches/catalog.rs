use otel_semconv_diff::{compare, parse, Rules};
use std::hint::black_box;
use std::time::Instant;
fn main() {
    let entries = (0..10_000).map(|i| format!("{{\"id\":\"attr.{i}\",\"name\":\"attr.{i}\",\"kind\":\"attribute\",\"type\":\"string\"}}")) .collect::<Vec<_>>().join(",");
    let json =
        format!("{{\"schema_version\":1,\"release\":\"bench\",\"conventions\":[{entries}]}}");
    let started = Instant::now();
    let schema = parse(black_box(&json)).unwrap();
    eprintln!("parse 10k catalog: {:?}", started.elapsed());
    let started = Instant::now();
    black_box(compare(&schema, &schema, &Rules::default()).unwrap());
    eprintln!("compare 10k catalog: {:?}", started.elapsed());
}
