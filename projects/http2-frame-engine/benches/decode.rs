use http2_frame_engine::{Config, Decoder, Event};
use std::time::Instant;

fn main() {
    let mut bytes = Vec::new();
    for _ in 0..20_000 {
        bytes.extend_from_slice(&[0, 0, 8, 0, 0, 0, 0, 0, 1]);
        bytes.extend_from_slice(b"payload!");
    }
    for (name, fragment) in [("contiguous", bytes.len()), ("fragmented-13", 13)] {
        let start = Instant::now();
        let mut count = 0usize;
        for _ in 0..20 {
            let mut decoder = Decoder::new(Config::default());
            for part in bytes.chunks(fragment) {
                count += decoder
                    .feed(part)
                    .iter()
                    .filter(|e| matches!(e, Event::Frame(_)))
                    .count();
            }
            count += decoder
                .finish()
                .iter()
                .filter(|e| matches!(e, Event::Frame(_)))
                .count();
        }
        let elapsed = start.elapsed();
        println!(
            "{name}: frames={} elapsed_ms={:.2} frames_per_sec={:.0}",
            count,
            elapsed.as_secs_f64() * 1000.0,
            count as f64 / elapsed.as_secs_f64()
        );
    }
}
