use prefix_compressed_record_codec::{Encoder, EncoderConfig, IndexedReader, Limits};
use std::{env, fs, time::Instant};

fn main() {
    if let Err(e) = run() {
        eprintln!("pcrc: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return Err("usage: pcrc encode|inspect|verify|bench ...".into());
    }
    match args[1].as_str() {
        "encode" => {
            if args.len() != 4 {
                return Err("usage: pcrc encode COUNT OUTPUT".into());
            }
            let n = args[2].parse::<usize>()?;
            let file = fs::File::create(&args[3])?;
            let mut enc = Encoder::new(file, EncoderConfig::default())?;
            for i in 0..n {
                let key = format!("record/{i:012}");
                let val = format!("deterministic value for record {i}");
                enc.push(key.as_bytes(), val.as_bytes())?;
            }
            enc.finish()?;
        }
        "inspect" | "verify" => {
            if args.len() != 3 {
                return Err("usage: pcrc inspect|verify FILE".into());
            }
            let data = fs::read(&args[2])?;
            let reader = IndexedReader::open(data.as_slice(), Limits::default())?;
            reader.verify()?;
            if args[1] == "inspect" {
                println!(
                    "version=1 blocks={} bytes={}",
                    reader.block_count(),
                    data.len()
                );
            } else {
                println!("verified {} blocks", reader.block_count());
            }
        }
        "bench" => {
            let n = args
                .get(2)
                .map(|x| x.parse())
                .transpose()?
                .unwrap_or(100_000usize);
            let start = Instant::now();
            let mut enc = Encoder::new(Vec::new(), EncoderConfig::default())?;
            let mut plain = 0usize;
            for i in 0..n {
                let key = format!("prefix/common/{i:010}");
                let val = format!("value-{i}");
                plain += key.len() + val.len();
                enc.push(key.as_bytes(), val.as_bytes())?;
            }
            let bytes = enc.finish()?;
            let elapsed = start.elapsed();
            println!(
                "records={n} compressed={} uncompressed={} ratio={:.3} elapsed_ms={}",
                bytes.len(),
                plain,
                bytes.len() as f64 / plain.max(1) as f64,
                elapsed.as_millis()
            );
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
