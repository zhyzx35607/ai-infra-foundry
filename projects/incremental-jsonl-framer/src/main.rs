use incremental_jsonl_framer::{Event, JsonlFramer, RecoveryPolicy};
use std::time::Instant;

fn main() {
    let mut records = 1_000_000usize;
    let mut record_bytes = 96usize;
    let mut chunk_size = 64 * 1024usize;
    let mut malformed_every = 0usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args.next().unwrap_or_else(|| usage());
        match arg.as_str() {
            "--records" => records = value.parse().unwrap_or_else(|_| usage()),
            "--record-bytes" => record_bytes = value.parse().unwrap_or_else(|_| usage()),
            "--chunk-size" => chunk_size = value.parse().unwrap_or_else(|_| usage()),
            "--malformed-every" => malformed_every = value.parse().unwrap_or_else(|_| usage()),
            _ => usage(),
        }
    }
    assert!(
        record_bytes >= 2 && chunk_size > 0,
        "record-bytes >= 2 and chunk-size > 0 required"
    );
    let mut framer = JsonlFramer::new(record_bytes + 1, RecoveryPolicy::SkipRecord);
    let mut chunk = Vec::with_capacity(chunk_size);
    let mut peak = 0usize;
    let mut good = 0usize;
    let mut errors = 0usize;
    let mut total = 0u64;
    let start = Instant::now();
    for index in 0..records {
        let malformed = malformed_every > 0 && (index + 1) % malformed_every == 0;
        let fill = b'a';
        let mut line = vec![fill; record_bytes - 1];
        if malformed {
            line[record_bytes / 2] = 0xff;
        } else {
            line[0] = b'{';
            line[record_bytes - 2] = b'}';
        }
        line.push(b'\n');
        total += line.len() as u64;
        for part in line.chunks(chunk_size) {
            chunk.extend_from_slice(part);
            if chunk.len() == chunk_size {
                consume(framer.feed(&chunk).unwrap(), &mut good, &mut errors);
                peak = peak.max(framer.peak_retained_bytes());
                chunk.clear();
            }
        }
    }
    if !chunk.is_empty() {
        consume(framer.feed(&chunk).unwrap(), &mut good, &mut errors);
        peak = peak.max(framer.peak_retained_bytes());
    }
    consume(framer.finish().unwrap(), &mut good, &mut errors);
    let elapsed = start.elapsed().as_secs_f64();
    println!("records={records} bytes={total} good={good} malformed={errors} elapsed_s={elapsed:.3} records_per_s={:.0} mib_per_s={:.2} peak_record_buffer_bytes={peak}",
        good as f64 / elapsed, total as f64 / elapsed / (1024.0 * 1024.0));
}

fn consume(events: Vec<Event>, good: &mut usize, errors: &mut usize) {
    for event in events {
        match event {
            Event::Record(_) => *good += 1,
            Event::Error(_) => *errors += 1,
        }
    }
}

fn usage() -> ! {
    eprintln!("usage: jsonl-framer-bench [--records N] [--record-bytes N] [--chunk-size N] [--malformed-every N]");
    std::process::exit(2)
}
