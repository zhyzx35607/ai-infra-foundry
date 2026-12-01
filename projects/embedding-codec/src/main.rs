use embedding_codec::{Codec, QuantizerKind};
use std::env;
use std::fs;
use std::time::Instant;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("benchmark") => benchmark(&args),
        Some("train") => train(&args),
        Some("encode") => encode(&args),
        Some("decode") => decode(&args),
        _ => {
            usage();
            Ok(())
        }
    }
}

fn usage() {
    eprintln!("embedding-codec benchmark [--kind scalar|pq] [--seed N] [--vectors N] [--dimension N] [--subvectors N] [--centroids N]\nembedding-codec train <scalar|pq> <input.txt> <model.bin> [subvectors] [centroids]\nembedding-codec encode <model.bin> <vector.txt> <frame.bin>\nembedding-codec decode <frame.bin>");
}

fn option(
    args: &[String],
    name: &str,
    default: usize,
) -> Result<usize, Box<dyn std::error::Error>> {
    match args.iter().position(|x| x == name) {
        Some(i) => Ok(args.get(i + 1).ok_or("missing option value")?.parse()?),
        None => Ok(default),
    }
}

fn text_vectors(path: &str) -> Result<Vec<Vec<f32>>, Box<dyn std::error::Error>> {
    let source = fs::read_to_string(path)?;
    let mut vectors = Vec::new();
    for line in source.lines().filter(|line| !line.trim().is_empty()) {
        vectors.push(
            line.split_whitespace()
                .map(str::parse)
                .collect::<Result<Vec<f32>, _>>()?,
        );
    }
    Ok(vectors)
}

fn train(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() < 5 {
        usage();
        return Err("train requires a mode, input and output".into());
    }
    let vectors = text_vectors(&args[3])?;
    let codec = match args[2].as_str() {
        "scalar" => Codec::train_scalar(&vectors)?,
        "pq" => Codec::train_product(
            &vectors,
            args.get(5).map(|s| s.parse()).transpose()?.unwrap_or(4),
            args.get(6).map(|s| s.parse()).transpose()?.unwrap_or(16),
            20,
        )?,
        _ => return Err("mode must be scalar or pq".into()),
    };
    fs::write(&args[4], codec.encode_model())?;
    println!(
        "wrote {}-dimensional {:?} model",
        codec.dimension(),
        codec.kind()
    );
    Ok(())
}

fn encode(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() != 5 {
        usage();
        return Err("encode requires model frame, vector, and output paths".into());
    }
    let codec = Codec::decode_model(&fs::read(&args[2])?)?;
    let vectors = text_vectors(&args[3])?;
    if vectors.len() != 1 {
        return Err("vector input must contain exactly one line".into());
    }
    fs::write(&args[4], codec.encode_frame(&vectors[0])?)?;
    Ok(())
}

fn decode(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() != 3 {
        usage();
        return Err("decode requires a frame path".into());
    }
    let (_, vector) = Codec::decode_frame(&fs::read(&args[2])?)?;
    println!(
        "{}",
        vector
            .iter()
            .map(|x| format!("{x:.7}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    Ok(())
}

fn benchmark(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let count = option(args, "--vectors", 256)?;
    let dimension = option(args, "--dimension", 16)?;
    let subvectors = option(args, "--subvectors", 4)?;
    let centroids = option(args, "--centroids", 16)?;
    let seed = option(args, "--seed", 42)? as u64;
    if count < 4 || dimension == 0 || dimension > 4096 {
        return Err("benchmark requires >=4 vectors and dimension in 1..=4096".into());
    }
    let mut rng = seed;
    let mut vectors = Vec::with_capacity(count);
    for _ in 0..count {
        let mut row = Vec::with_capacity(dimension);
        for _ in 0..dimension {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            row.push(((rng % 100_000) as f32 / 100_000.0) * 2.0 - 1.0);
        }
        vectors.push(row);
    }
    let kind = args
        .iter()
        .position(|x| x == "--kind")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        .unwrap_or("pq");
    let codec = match kind {
        "scalar" => Codec::train_scalar(&vectors)?,
        "pq" => Codec::train_product(&vectors, subvectors, centroids, 12)?,
        _ => return Err("--kind must be scalar or pq".into()),
    };
    let start = Instant::now();
    let payloads: Vec<Vec<u8>> = vectors
        .iter()
        .map(|v| codec.encode(v))
        .collect::<Result<_, _>>()?;
    let encode_seconds = start.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
    let start = Instant::now();
    let decoded: Vec<Vec<f32>> = payloads
        .iter()
        .map(|p| codec.decode(p))
        .collect::<Result<_, _>>()?;
    let decode_seconds = start.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
    let k = 10.min(count - 1);
    let mut recall_sum = 0.0;
    for query_index in 0..count {
        let exact = ranked(&vectors, &vectors[query_index], query_index, k);
        let approx = ranked(&decoded, &decoded[query_index], query_index, k);
        let overlap = exact.iter().filter(|i| approx.contains(i)).count();
        recall_sum += overlap as f64 / k as f64;
    }
    let frame = codec.encode_frame(&vectors[0])?;
    let repeated = codec.encode_frame(&vectors[0])?;
    let mut damaged = frame.clone();
    let byte = damaged.len() - 5;
    damaged[byte] ^= 1;
    let corruption_rejected = Codec::decode_frame(&damaged).is_err();
    if frame != repeated || !corruption_rejected {
        return Err("determinism/corruption self-check failed".into());
    }
    println!("kind={kind} seed={seed} vectors={count} dimension={dimension} k={k}");
    println!("recall@{k}={:.6}", recall_sum / count as f64);
    println!(
        "encoded_bytes_per_vector={} payload_bytes={} frame_bytes={}",
        payloads.iter().map(Vec::len).sum::<usize>() / count,
        codec.encoded_len(),
        frame.len()
    );
    println!(
        "encode_vectors_per_second={:.2} decode_vectors_per_second={:.2}",
        count as f64 / encode_seconds,
        count as f64 / decode_seconds
    );
    println!("deterministic=true corruption_rejected=true");
    Ok(())
}

fn ranked(vectors: &[Vec<f32>], query: &[f32], exclude: usize, k: usize) -> Vec<usize> {
    let mut scores: Vec<(f64, usize)> = vectors
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != exclude)
        .map(|(i, row)| {
            let score = query
                .iter()
                .zip(row)
                .map(|(&a, &b)| {
                    let d = f64::from(a) - f64::from(b);
                    d * d
                })
                .sum();
            (score, i)
        })
        .collect();
    scores.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    scores.into_iter().take(k).map(|(_, i)| i).collect()
}

#[allow(dead_code)]
fn kind_name(kind: QuantizerKind) -> &'static str {
    match kind {
        QuantizerKind::Scalar => "scalar",
        QuantizerKind::Product => "pq",
    }
}
