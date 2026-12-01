use std::{env, fs};
use streaming_multipart::{Limits, Parser};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = env::args().collect();
    let chunk: usize = a.get(1).map_or(Ok(7), |x| x.parse())?;
    let boundary = a.get(2).map_or("demo", String::as_str);
    let input = a.get(3).map(fs::read).transpose()?.unwrap_or_else(|| {
        b"--demo\r\nContent-Type: application/octet-stream\r\n\r\nstreamed body\r\n--demo--"
            .to_vec()
    });
    let mut bytes = 0usize;
    let mut p = Parser::new(boundary, Limits::default(), |_, d| bytes += d.len())?;
    for c in input.chunks(chunk.max(1)) {
        p.feed(c)?
    }
    p.finish()?;
    let parts = p.parts_seen();
    let peak = p.peak_buffered();
    drop(p);
    println!("bytes={bytes} parts={parts} peak_buffered={peak}");
    Ok(())
}
