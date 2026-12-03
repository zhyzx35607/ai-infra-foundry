use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::process;
use streaming_ctc_prefix_decoder::{DecoderConfig, Hypothesis, StepStats, StreamingDecoder};

const VERIFY_FRAMES: usize = 6;
const VERIFY_VOCABULARY: usize = 4;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage().to_string());
    };
    match command {
        "decode" => run_decode(&args[1..]),
        "verify" => run_verify(&args[1..]),
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(format!("unknown command `{command}`\n{}", usage())),
    }
}

fn usage() -> &'static str {
    "usage:\n  streaming-ctc-prefix-decoder decode (--synthetic | --input PATH) [--seed N] [--frames N] [--vocab N] [--blank ID] [--beam-width N] [--token-prune N] [--max-prefix-len N] [--nbest N] [--json]\n  streaming-ctc-prefix-decoder verify [--seed N] [--exhaustive] [--chunk-partitions] [--json]\n\nLocal logits use one whitespace- or comma-delimited frame per nonempty line."
}

#[derive(Debug)]
struct DecodeOptions {
    synthetic: bool,
    input: Option<String>,
    seed: u64,
    frames: Option<usize>,
    vocabulary_size: Option<usize>,
    blank_id: usize,
    beam_width: usize,
    token_prune: Option<usize>,
    max_prefix_len: usize,
    nbest: usize,
    json: bool,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            synthetic: false,
            input: None,
            seed: 46,
            frames: None,
            vocabulary_size: None,
            blank_id: 0,
            beam_width: 16,
            token_prune: None,
            max_prefix_len: 64,
            nbest: 10,
            json: false,
        }
    }
}

fn run_decode(args: &[String]) -> Result<(), String> {
    let options = parse_decode_options(args)?;
    if options.synthetic == options.input.is_some() {
        return Err("choose exactly one of --synthetic or --input PATH".to_string());
    }

    let (frames, input_kind, seed) = if options.synthetic {
        let count = options.frames.unwrap_or(8);
        let vocabulary_size = options.vocabulary_size.unwrap_or(5);
        if count == 0 {
            return Err("--frames must be positive".to_string());
        }
        if vocabulary_size == 0 {
            return Err("--vocab must be positive".to_string());
        }
        (
            synthetic_logits(count, vocabulary_size, options.seed),
            "synthetic",
            Some(options.seed),
        )
    } else {
        if options.frames.is_some() {
            return Err("--frames is only valid with --synthetic".to_string());
        }
        let path = options.input.as_ref().expect("validated input path");
        let frames = read_logits(path)?;
        let inferred = frames.first().map(Vec::len).unwrap_or(0);
        if inferred == 0 {
            return Err("local logits must contain at least one frame and one class".to_string());
        }
        if let Some(vocabulary_size) = options.vocabulary_size {
            if vocabulary_size != inferred {
                return Err(format!(
                    "--vocab is {vocabulary_size}, but input rows contain {inferred} logits"
                ));
            }
        }
        (frames, "local", None)
    };

    let vocabulary_size = options
        .vocabulary_size
        .or_else(|| frames.first().map(Vec::len))
        .ok_or_else(|| "unable to infer vocabulary size".to_string())?;
    let config = DecoderConfig {
        vocabulary_size,
        blank_id: options.blank_id,
        beam_width: options.beam_width,
        token_prune: options.token_prune,
        max_prefix_len: options.max_prefix_len,
    };
    let mut decoder = StreamingDecoder::new(config).map_err(|error| error.to_string())?;
    let stats = decoder
        .push_chunk(&frames)
        .map_err(|error| error.to_string())?;
    let active_prefixes_by_frame = active_prefix_counts(&stats);
    let hypotheses = decoder.hypotheses(options.nbest);
    let report = json!({
        "mode": "decode",
        "input": {
            "kind": input_kind,
            "seed": seed,
            "frames": frames.len(),
            "vocabulary_size": vocabulary_size,
            "blank_id": options.blank_id,
        },
        "pruning": {
            "beam_width": options.beam_width,
            "token_prune": options.token_prune,
            "max_prefix_len": options.max_prefix_len,
        },
        "hypotheses": hypotheses_json(&hypotheses),
        "active_prefixes_by_frame": active_prefixes_by_frame,
        "processed_frames": decoder.frames_processed(),
        "final_active_prefixes": decoder.active_prefixes(),
    });
    if options.json {
        print_json(&report)?;
    } else {
        print_human_report(&report);
    }
    Ok(())
}

fn parse_decode_options(args: &[String]) -> Result<DecodeOptions, String> {
    let mut options = DecodeOptions::default();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "--synthetic" => options.synthetic = true,
            "--json" => options.json = true,
            "--input" => options.input = Some(next_value(args, &mut index, flag)?.to_string()),
            "--seed" => options.seed = parse_value(args, &mut index, flag)?,
            "--frames" => options.frames = Some(parse_value(args, &mut index, flag)?),
            "--vocab" => options.vocabulary_size = Some(parse_value(args, &mut index, flag)?),
            "--blank" => options.blank_id = parse_value(args, &mut index, flag)?,
            "--beam-width" => options.beam_width = parse_value(args, &mut index, flag)?,
            "--token-prune" => options.token_prune = Some(parse_value(args, &mut index, flag)?),
            "--max-prefix-len" => options.max_prefix_len = parse_value(args, &mut index, flag)?,
            "--nbest" => options.nbest = parse_value(args, &mut index, flag)?,
            _ => return Err(format!("unknown decode option `{flag}`")),
        }
        index += 1;
    }
    Ok(options)
}

fn run_verify(args: &[String]) -> Result<(), String> {
    let mut seed = 46_u64;
    let mut check_exhaustive = false;
    let mut check_chunks = false;
    let mut as_json = false;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "--seed" => seed = parse_value(args, &mut index, flag)?,
            "--exhaustive" => check_exhaustive = true,
            "--chunk-partitions" => check_chunks = true,
            "--json" => as_json = true,
            _ => return Err(format!("unknown verify option `{flag}`")),
        }
        index += 1;
    }

    let frames = synthetic_logits(VERIFY_FRAMES, VERIFY_VOCABULARY, seed);
    let blank_id = 0;
    let nbest_decoder = decode_frames(
        &frames,
        DecoderConfig {
            vocabulary_size: VERIFY_VOCABULARY,
            blank_id,
            beam_width: 8,
            token_prune: Some(2),
            max_prefix_len: VERIFY_FRAMES,
        },
    )?;
    let nbest = nbest_decoder.decoder.hypotheses(10);

    let exhaustive_report = if check_exhaustive {
        let exhaustive_decoder = decode_frames(
            &frames,
            DecoderConfig {
                vocabulary_size: VERIFY_VOCABULARY,
                blank_id,
                // There are at most V^T frame paths, so this beam cannot prune
                // any distinct prefix in this deliberately small verifier case.
                beam_width: VERIFY_VOCABULARY.pow(VERIFY_FRAMES as u32),
                token_prune: None,
                max_prefix_len: VERIFY_FRAMES,
            },
        )?;
        let beam_hypotheses = exhaustive_decoder.decoder.hypotheses(usize::MAX);
        let enumerated = exhaustive_path_scores(&frames, blank_id)?;
        let (agrees, max_abs_score_error, missing_prefixes, unexpected_prefixes) =
            compare_scores(&beam_hypotheses, &enumerated, 1.0e-9);
        Some(json!({
            "agrees": agrees,
            "beam_prefix_count": beam_hypotheses.len(),
            "enumerated_prefix_count": enumerated.len(),
            "max_abs_score_error": finite_or_null(max_abs_score_error),
            "missing_prefixes": missing_prefixes,
            "unexpected_prefixes": unexpected_prefixes,
            "tolerance": 1.0e-9,
        }))
    } else {
        None
    };

    let chunk_report = if check_chunks {
        let config = DecoderConfig {
            vocabulary_size: VERIFY_VOCABULARY,
            blank_id,
            beam_width: 8,
            token_prune: Some(2),
            max_prefix_len: VERIFY_FRAMES,
        };
        let baseline = decode_frames(&frames, config.clone())?;
        let partitions_checked = 1_usize << (frames.len() - 1);
        let mut all_identical = true;
        for partition_mask in 0..partitions_checked {
            let mut decoder =
                StreamingDecoder::new(config.clone()).map_err(|error| error.to_string())?;
            let mut partition_stats: Vec<StepStats> = Vec::with_capacity(frames.len());
            let mut chunk_start = 0;
            for chunk_end in 1..=frames.len() {
                let boundary =
                    chunk_end == frames.len() || partition_mask & (1 << (chunk_end - 1)) != 0;
                if boundary {
                    partition_stats.extend(
                        decoder
                            .push_chunk(&frames[chunk_start..chunk_end])
                            .map_err(|error| error.to_string())?,
                    );
                    chunk_start = chunk_end;
                }
            }
            let partition_hypotheses = decoder.hypotheses(usize::MAX);
            let baseline_hypotheses = baseline.decoder.hypotheses(usize::MAX);
            let outputs_match = same_hypotheses(&baseline_hypotheses, &partition_hypotheses);
            let active_counts_match =
                active_prefix_counts(&baseline.stats) == active_prefix_counts(&partition_stats);
            all_identical &= outputs_match && active_counts_match;
        }
        Some(json!({
            "partitions_checked": partitions_checked,
            "identical": all_identical,
            "pruning": {"beam_width": 8, "token_prune": 2, "max_prefix_len": VERIFY_FRAMES},
        }))
    } else {
        None
    };

    let exhaustive_agreement = exhaustive_report
        .as_ref()
        .and_then(|value| value.get("agrees"))
        .and_then(Value::as_bool);
    let chunk_partitions_identical = chunk_report
        .as_ref()
        .and_then(|value| value.get("identical"))
        .and_then(Value::as_bool);
    let report = json!({
        "mode": "verify",
        "seed": seed,
        "frames": VERIFY_FRAMES,
        "vocabulary_size": VERIFY_VOCABULARY,
        "blank_id": blank_id,
        "hypotheses": hypotheses_json(&nbest),
        "active_prefixes_by_frame": active_prefix_counts(&nbest_decoder.stats),
        "verification": {
            "exhaustive_agreement": exhaustive_agreement,
            "exhaustive": exhaustive_report,
            "chunk_partitions_identical": chunk_partitions_identical,
            "chunk_partitions": chunk_report,
        },
    });

    if as_json {
        print_json(&report)?;
    } else {
        println!("verification seed: {seed}");
        if let Some(agrees) = exhaustive_agreement {
            println!("exhaustive CTC path agreement: {agrees}");
        }
        if let Some(identical) = chunk_partitions_identical {
            println!("chunk partition equivalence: {identical}");
        }
        for hypothesis in &nbest {
            println!("{:?}\t{:.9}", hypothesis.tokens, hypothesis.score);
        }
    }

    if exhaustive_agreement == Some(false) || chunk_partitions_identical == Some(false) {
        return Err("verification check failed".to_string());
    }
    Ok(())
}

struct DecodeResult {
    decoder: StreamingDecoder,
    stats: Vec<StepStats>,
}

fn decode_frames(frames: &[Vec<f64>], config: DecoderConfig) -> Result<DecodeResult, String> {
    let mut decoder = StreamingDecoder::new(config).map_err(|error| error.to_string())?;
    let stats = decoder
        .push_chunk(frames)
        .map_err(|error| error.to_string())?;
    Ok(DecodeResult { decoder, stats })
}

fn active_prefix_counts(stats: &[StepStats]) -> Vec<usize> {
    stats.iter().map(|step| step.active_prefixes).collect()
}

fn hypotheses_json(hypotheses: &[Hypothesis]) -> Vec<Value> {
    hypotheses
        .iter()
        .map(|hypothesis| {
            json!({
                "tokens": hypothesis.tokens,
                "score": finite_or_null(hypothesis.score),
                "blank_score": finite_or_null(hypothesis.blank_score),
                "nonblank_score": finite_or_null(hypothesis.nonblank_score),
            })
        })
        .collect()
}

fn finite_or_null(value: f64) -> Value {
    if value.is_finite() {
        json!(value)
    } else {
        Value::Null
    }
}

fn print_json(value: &Value) -> Result<(), String> {
    let rendered = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    println!("{rendered}");
    Ok(())
}

fn print_human_report(report: &Value) {
    println!("{}", report["mode"].as_str().unwrap_or("decode"));
    if let Some(hypotheses) = report["hypotheses"].as_array() {
        for (rank, hypothesis) in hypotheses.iter().enumerate() {
            println!(
                "{}. {:?}\t{}",
                rank + 1,
                hypothesis["tokens"],
                hypothesis["score"]
            );
        }
    }
    println!(
        "active prefixes/frame: {}",
        report["active_prefixes_by_frame"]
    );
}

fn read_logits(path: &str) -> Result<Vec<Vec<f64>>, String> {
    let contents =
        fs::read_to_string(path).map_err(|error| format!("read logits `{path}`: {error}"))?;
    let mut frames = Vec::new();
    let mut expected_width = None;
    for (line_number, line) in contents.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default();
        let values = line
            .replace(',', " ")
            .split_whitespace()
            .map(|value| {
                value.parse::<f64>().map_err(|error| {
                    format!(
                        "invalid logit `{value}` on line {}: {error}",
                        line_number + 1
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if values.is_empty() {
            continue;
        }
        if let Some(width) = expected_width {
            if values.len() != width {
                return Err(format!(
                    "ragged logits: line {} has {} classes, expected {width}",
                    line_number + 1,
                    values.len()
                ));
            }
        } else {
            expected_width = Some(values.len());
        }
        frames.push(values);
    }
    Ok(frames)
}

fn synthetic_logits(frames: usize, vocabulary_size: usize, seed: u64) -> Vec<Vec<f64>> {
    let mut rng = SplitMix64::new(seed);
    (0..frames)
        .map(|_| {
            (0..vocabulary_size)
                .map(|_| (rng.unit_f64() * 2.0 - 1.0) * 2.7)
                .collect()
        })
        .collect()
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn unit_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1_u64 << 53) as f64)
    }
}

fn exhaustive_path_scores(
    frames: &[Vec<f64>],
    blank_id: usize,
) -> Result<BTreeMap<Vec<usize>, f64>, String> {
    let mut log_probabilities = Vec::with_capacity(frames.len());
    for (frame_index, logits) in frames.iter().enumerate() {
        log_probabilities.push(log_softmax(logits).map_err(|error| {
            format!(
                "invalid frame {} in exhaustive verifier: {error}",
                frame_index + 1
            )
        })?);
    }
    let mut paths = BTreeMap::new();
    enumerate_paths(
        &log_probabilities,
        blank_id,
        0,
        0.0,
        &mut Vec::with_capacity(frames.len()),
        &mut paths,
    );
    Ok(paths)
}

fn enumerate_paths(
    frames: &[Vec<f64>],
    blank_id: usize,
    frame_index: usize,
    path_score: f64,
    path: &mut Vec<usize>,
    collapsed_scores: &mut BTreeMap<Vec<usize>, f64>,
) {
    if frame_index == frames.len() {
        let mut collapsed = Vec::with_capacity(path.len());
        let mut previous = None;
        for &token in path.iter() {
            if token != blank_id && Some(token) != previous {
                collapsed.push(token);
            }
            previous = Some(token);
        }
        let current = collapsed_scores
            .entry(collapsed)
            .or_insert(f64::NEG_INFINITY);
        *current = log_add(*current, path_score);
        return;
    }
    for (token, &log_probability) in frames[frame_index].iter().enumerate() {
        path.push(token);
        enumerate_paths(
            frames,
            blank_id,
            frame_index + 1,
            path_score + log_probability,
            path,
            collapsed_scores,
        );
        path.pop();
    }
}

fn log_softmax(logits: &[f64]) -> Result<Vec<f64>, String> {
    if logits.is_empty() {
        return Err("frame has no classes".to_string());
    }
    if logits
        .iter()
        .any(|value| value.is_nan() || *value == f64::INFINITY)
    {
        return Err("frame contains NaN or positive infinity".to_string());
    }
    let max = logits.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if max == f64::NEG_INFINITY {
        return Err("frame is impossible (all classes are negative infinity)".to_string());
    }
    let normalizer = logits
        .iter()
        .map(|value| (*value - max).exp())
        .sum::<f64>()
        .ln();
    Ok(logits
        .iter()
        .map(|value| {
            if *value == f64::NEG_INFINITY {
                f64::NEG_INFINITY
            } else {
                *value - max - normalizer
            }
        })
        .collect())
}

fn compare_scores(
    hypotheses: &[Hypothesis],
    exhaustive: &BTreeMap<Vec<usize>, f64>,
    tolerance: f64,
) -> (bool, f64, usize, usize) {
    let beam_scores = hypotheses
        .iter()
        .map(|hypothesis| (hypothesis.tokens.clone(), hypothesis.score))
        .collect::<BTreeMap<_, _>>();
    let missing = exhaustive
        .keys()
        .filter(|prefix| !beam_scores.contains_key(*prefix))
        .count();
    let unexpected = beam_scores
        .keys()
        .filter(|prefix| !exhaustive.contains_key(*prefix))
        .count();
    let mut max_error = 0.0_f64;
    let mut scores_match = true;
    for (prefix, expected) in exhaustive {
        if let Some(actual) = beam_scores.get(prefix) {
            let error = (actual - expected).abs();
            max_error = max_error.max(error);
            scores_match &= error <= tolerance;
        } else {
            scores_match = false;
        }
    }
    (
        scores_match && missing == 0 && unexpected == 0,
        max_error,
        missing,
        unexpected,
    )
}

fn same_hypotheses(left: &[Hypothesis], right: &[Hypothesis]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            left.tokens == right.tokens
                && left.score.to_bits() == right.score.to_bits()
                && left.blank_score.to_bits() == right.blank_score.to_bits()
                && left.nonblank_score.to_bits() == right.nonblank_score.to_bits()
        })
}

fn log_add(left: f64, right: f64) -> f64 {
    if left == f64::NEG_INFINITY {
        return right;
    }
    if right == f64::NEG_INFINITY {
        return left;
    }
    let high = left.max(right);
    let low = left.min(right);
    high + (low - high).exp().ln_1p()
}

fn next_value<'a>(args: &'a [String], index: &mut usize, flag: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn parse_value<T>(args: &[String], index: &mut usize, flag: &str) -> Result<T, String>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    let value = next_value(args, index, flag)?;
    value
        .parse()
        .map_err(|error| format!("invalid value for {flag}: {error}"))
}
