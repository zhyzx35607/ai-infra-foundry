use std::io::{self, Read};
use streaming_csv_query::{run, MalformedPolicy, Plan, ValueType};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("bench") {
        eprintln!(
            "usage: streaming-csv-query bench [rows] [width] [quote-rate-percent] [chunk-size]"
        );
        return Ok(());
    }
    let rows = parse(&args, 2, 1_000_000usize)?;
    let width = parse(&args, 3, 8usize)?.max(1);
    let quote_rate = parse(&args, 4, 25usize)?.min(100);
    let chunk = parse(&args, 5, 64 * 1024usize)?.max(1);
    let data = Corpus {
        rows,
        width,
        quote_rate,
        next_row: 0,
        seed: 0x9e37_79b9,
        pending: Vec::new(),
        offset: 0,
    };
    let projection = (0..width).collect();
    let types = (0..width)
        .map(|i| {
            if i == 0 {
                ValueType::Integer
            } else {
                ValueType::Text
            }
        })
        .collect();
    let plan = Plan::new(projection, types, None).map_err(io::Error::other)?;
    let started = std::time::Instant::now();
    let counters = run(data, chunk, &plan, MalformedPolicy::Abort, |_| {})?;
    let elapsed = started.elapsed();
    println!(
        "rows={} bytes={} chunk={} elapsed_ms={} mib_s={:.2} rows_s={:.0}",
        counters.rows,
        counters.bytes,
        chunk,
        elapsed.as_millis(),
        counters.bytes as f64 / elapsed.as_secs_f64() / (1024.0 * 1024.0),
        counters.rows as f64 / elapsed.as_secs_f64()
    );
    Ok(())
}
fn parse<T: std::str::FromStr>(
    args: &[String],
    index: usize,
    default: T,
) -> Result<T, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    match args.get(index) {
        Some(value) => Ok(value.parse()?),
        None => Ok(default),
    }
}

struct Corpus {
    rows: usize,
    width: usize,
    quote_rate: usize,
    next_row: usize,
    seed: u64,
    pending: Vec<u8>,
    offset: usize,
}
impl Corpus {
    fn make_row(&mut self) {
        self.pending.clear();
        self.offset = 0;
        for col in 0..self.width {
            if col != 0 {
                self.pending.push(b',');
            }
            self.seed ^= self.seed << 7;
            self.seed ^= self.seed >> 9;
            self.seed ^= self.seed << 8;
            if col != 0 && self.seed % 100 < self.quote_rate as u64 {
                self.pending
                    .extend_from_slice(format!("\"value,{}\"", self.seed % 10000).as_bytes());
            } else {
                let value = if col == 0 {
                    self.next_row as u64
                } else {
                    self.seed % 10000
                };
                self.pending.extend_from_slice(value.to_string().as_bytes());
            }
        }
        self.pending.push(b'\n');
        self.next_row += 1;
    }
}
impl Read for Corpus {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        while self.offset == self.pending.len() && self.next_row < self.rows {
            self.make_row();
        }
        if self.offset == self.pending.len() {
            return Ok(0);
        }
        let count = output.len().min(self.pending.len() - self.offset);
        output[..count].copy_from_slice(&self.pending[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}
