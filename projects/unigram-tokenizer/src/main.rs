use std::fs::File;
use std::io::BufReader;
use std::time::Instant;
use unigram_tokenizer::{read_corpus, train, CorpusLimits, Model, TrainConfig};

fn usage() -> &'static str {
    "usage: unigram-tokenizer train --input FILE --model FILE [--min-vocab N --max-vocab N --max-token-chars N]\n       unigram-tokenizer encode --model FILE --text TEXT\n       unigram-tokenizer inspect --model FILE\n       unigram-tokenizer benchmark [--seed N --records N --iterations N]"
}

fn option(args: &[String], name: &str, default: &str) -> Result<String, String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
        .or_else(|| {
            if args.contains(&name.to_string()) {
                None
            } else {
                Some(default.into())
            }
        })
        .ok_or_else(|| format!("missing value for {name}"))
}

fn load_model(path: &str) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let model: Model = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    model.validate().map_err(|e| e.to_string())?;
    Ok(model)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args
        .first()
        .map(String::as_str)
        .ok_or_else(|| usage().to_string())?;
    match command {
        "train" => {
            let input = option(&args[1..], "--input", "-")?;
            let output = option(&args[1..], "--model", "model.json")?;
            let min_vocab = option(&args[1..], "--min-vocab", "1")?
                .parse()
                .map_err(|_| "invalid --min-vocab")?;
            let max_vocab = option(&args[1..], "--max-vocab", "2000")?
                .parse()
                .map_err(|_| "invalid --max-vocab")?;
            let max_token_chars = option(&args[1..], "--max-token-chars", "8")?
                .parse()
                .map_err(|_| "invalid --max-token-chars")?;
            let reader: Box<dyn std::io::BufRead> = if input == "-" {
                Box::new(BufReader::new(std::io::stdin()))
            } else {
                Box::new(BufReader::new(
                    File::open(input).map_err(|e| e.to_string())?,
                ))
            };
            let corpus = read_corpus(
                reader,
                CorpusLimits {
                    max_bytes: 64 * 1024 * 1024,
                    max_records: 100_000,
                    max_line_bytes: 1024 * 1024,
                },
            )
            .map_err(|e| e.to_string())?;
            let model = train(
                &corpus,
                TrainConfig {
                    min_vocab,
                    max_vocab,
                    max_token_chars,
                    min_frequency: 1,
                    prune_fraction: 0.1,
                },
            )
            .map_err(|e| e.to_string())?;
            std::fs::write(
                &output,
                serde_json::to_vec_pretty(&model).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            println!(
                "fingerprint={} vocabulary={}",
                model.fingerprint(),
                model.tokens.len()
            );
        }
        "encode" => {
            let model = load_model(&option(&args[1..], "--model", "model.json")?)?;
            let text = option(&args[1..], "--text", "")?;
            println!(
                "{}",
                serde_json::to_string(&model.encode(&text, 4).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?
            );
        }
        "inspect" => {
            let model = load_model(&option(&args[1..], "--model", "model.json")?)?;
            println!(
                "version={} vocabulary={} fingerprint={}",
                model.version,
                model.tokens.len(),
                model.fingerprint()
            );
            for token in model.tokens {
                println!(
                    "{}\t{}\t{:.8}",
                    token.id,
                    token.text.escape_default(),
                    token.score
                );
            }
        }
        "benchmark" => {
            let seed: u64 = option(&args[1..], "--seed", "327")?
                .parse()
                .map_err(|_| "invalid --seed")?;
            let records: usize = option(&args[1..], "--records", "1000")?
                .parse()
                .map_err(|_| "invalid --records")?;
            let iterations: usize = option(&args[1..], "--iterations", "5")?
                .parse()
                .map_err(|_| "invalid --iterations")?;
            if records == 0 || iterations == 0 {
                return Err("benchmark counts must be positive".into());
            }
            let mut state = seed;
            let words = [
                "unigram",
                "tokenizer",
                "lattice",
                "encoding",
                "deterministic",
                "corpus",
            ];
            let mut corpus = Vec::with_capacity(records);
            for _ in 0..records {
                let mut sentence = String::new();
                for _ in 0..8 {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    sentence.push_str(words[(state as usize) % words.len()]);
                    sentence.push(' ');
                }
                corpus.push(sentence);
            }
            let model = train(
                &corpus,
                TrainConfig {
                    min_vocab: 1,
                    max_vocab: 2000,
                    max_token_chars: 12,
                    min_frequency: 1,
                    prune_fraction: 0.1,
                },
            )
            .map_err(|e| e.to_string())?;
            let started = Instant::now();
            let mut token_count = 0usize;
            for _ in 0..iterations {
                for item in &corpus {
                    token_count += model
                        .encode(item, 3)
                        .map_err(|e| e.to_string())?
                        .token_ids
                        .len();
                }
            }
            let elapsed = started.elapsed();
            println!("fingerprint={} records={} iterations={} tokens={} elapsed_ms={} records_per_sec={:.2}", model.fingerprint(), records, iterations, token_count, elapsed.as_millis(), (records * iterations) as f64 / elapsed.as_secs_f64());
        }
        _ => return Err(usage().into()),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
