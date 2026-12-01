use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use tokenizer_bpe_rs::{read_corpus, seeded_corpus, train, Artifact, CorpusLimits};

fn usage() -> &'static str { "usage:\n  tokenizer-bpe train <corpus> <artifact.json> <vocab-size> [max-lines] [max-bytes]\n  tokenizer-bpe encode <artifact.json> <text>\n  tokenizer-bpe decode <artifact.json> <comma-separated-ids>\n  tokenizer-bpe benchmark [seed] [lines] [line-bytes] [vocab-size]" }

fn load(path: &str) -> Result<Artifact, Box<dyn std::error::Error>> {
    let artifact: Artifact = serde_json::from_slice(&fs::read(path)?)?;
    artifact.validate().map_err(io::Error::other)?;
    Ok(artifact)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("train") if args.len() >= 5 => {
            let max_lines = args.get(5).map(|v| v.parse()).transpose()?.unwrap_or(1_000_000);
            let max_bytes = args.get(6).map(|v| v.parse()).transpose()?.unwrap_or(64 * 1024 * 1024);
            let corpus = read_corpus(io::BufReader::new(File::open(&args[2])?), CorpusLimits { max_lines, max_bytes, max_line_bytes: 1024 * 1024 })?;
            let artifact = train(&corpus, args[4].parse()?, 2);
            artifact.validate().map_err(io::Error::other)?;
            let mut output = File::create(&args[3])?; serde_json::to_writer(&mut output, &artifact)?; output.write_all(b"\n")?;
            eprintln!("trained {} lines, {} merges", corpus.len(), artifact.merges.len());
        }
        Some("encode") if args.len() == 4 => { let artifact = load(&args[2])?; let ids = artifact.encode(args[3].as_bytes()); println!("{}", ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")); }
        Some("decode") if args.len() == 4 => { let artifact = load(&args[2])?; let ids = if args[3].is_empty() { Vec::new() } else { args[3].split(',').map(str::parse).collect::<Result<Vec<u32>, _>>()? }; io::stdout().write_all(&artifact.decode(&ids)?)?; }
        Some("benchmark") => {
            let seed = args.get(2).map(|v| v.parse()).transpose()?.unwrap_or(42u64);
            let lines = args.get(3).map(|v| v.parse()).transpose()?.unwrap_or(10_000usize);
            let line_bytes = args.get(4).map(|v| v.parse()).transpose()?.unwrap_or(128usize);
            let vocab = args.get(5).map(|v| v.parse()).transpose()?.unwrap_or(320u32);
            let corpus = seeded_corpus(seed, lines, line_bytes);
            let start = std::time::Instant::now(); let artifact = train(&corpus, vocab, 2);
            let train_seconds = start.elapsed().as_secs_f64();
            let bytes: usize = corpus.iter().map(Vec::len).sum(); let start = std::time::Instant::now();
            let tokens: usize = corpus.iter().map(|line| artifact.encode(line).len()).sum(); let encode_seconds = start.elapsed().as_secs_f64();
            println!("seed={seed} lines={lines} bytes={bytes} vocab={} tokens={tokens} train_bytes_per_sec={:.0} encode_bytes_per_sec={:.0}", artifact.vocab_size, bytes as f64 / train_seconds.max(f64::MIN_POSITIVE), bytes as f64 / encode_seconds.max(f64::MIN_POSITIVE));
        }
        _ => { eprintln!("{}", usage()); std::process::exit(2); }
    }
    Ok(())
}
