use batched_logit_sampler::oracle;
use batched_logit_sampler::rng::CounterRng;
use batched_logit_sampler::{distribution, sample_prepared, History, SamplingParams, Scratch};
use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::str::FromStr;
use std::time::Instant;

const PROBABILITY_TOLERANCE: f64 = 1.0e-10;

fn main() {
    if let Err(error) = run() {
        eprintln!("error {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args().skip(1);
    let command = arguments.next().unwrap_or_else(|| "help".to_owned());
    let options = parse_options(arguments.collect())?;

    match command.as_str() {
        "sample" => sample_command(&options),
        "verify" => verify_command(&options),
        "bench" => bench_command(&options),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command {other:?}. Run with help for usage").into()),
    }
}

fn parse_options(arguments: Vec<String>) -> Result<HashMap<String, String>, Box<dyn Error>> {
    let mut options = HashMap::new();
    let mut index = 0;
    while index < arguments.len() {
        let key = &arguments[index];
        if !key.starts_with("--") {
            return Err(format!("unexpected argument {key:?}").into());
        }
        if key == "--json" {
            options.insert("json".to_owned(), "true".to_owned());
            index += 1;
            continue;
        }
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| format!("missing value for {key}"))?;
        if value.starts_with("--") {
            return Err(format!("missing value for {key}").into());
        }
        options.insert(key[2..].to_owned(), value.clone());
        index += 2;
    }
    Ok(options)
}

fn sample_command(options: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    let logits = parse_csv(
        options
            .get("logits")
            .map(String::as_str)
            .unwrap_or("2.0,1.0,0.0"),
    )?;
    let counts = parse_history(options.get("history").map(String::as_str).unwrap_or(""))?;
    let banned = parse_ids(options.get("ban").map(String::as_str).unwrap_or(""))?;
    let params = sampling_params(options)?;
    let seed = option_value(options, "seed", 20320_u64)?;
    let sequence_id = option_value(options, "sequence", 0_u64)?;
    let step = option_value(options, "step", 0_u64)?;

    let mut scratch = Scratch::default();
    let probabilities = distribution(
        &logits,
        params,
        History {
            counts: &counts,
            banned: &banned,
        },
        &mut scratch,
    )?;
    let mut random = CounterRng::new(seed, sequence_id, step);
    let selected = sample_prepared(probabilities, random.next_f64())
        .ok_or_else(|| "sampling distribution has no support".to_owned())?;

    println!(
        "selected token {} with probability {:.12}",
        selected.token_id, selected.probability
    );
    println!("support probabilities");
    for entry in probabilities {
        println!("{} {:.12}", entry.token_id, entry.probability);
    }
    Ok(())
}

fn sampling_params(options: &HashMap<String, String>) -> Result<SamplingParams, Box<dyn Error>> {
    let mut params = SamplingParams::default();
    if let Some(value) = options.get("temperature") {
        params.temperature = parse_value(value, "temperature")?;
    }
    if let Some(value) = options.get("repetition-penalty") {
        params.repetition_penalty = parse_value(value, "repetition-penalty")?;
    }
    if let Some(value) = options.get("presence-penalty") {
        params.presence_penalty = parse_value(value, "presence-penalty")?;
    }
    if let Some(value) = options.get("frequency-penalty") {
        params.frequency_penalty = parse_value(value, "frequency-penalty")?;
    }
    if let Some(value) = options.get("top-k") {
        params.top_k = Some(parse_value(value, "top-k")?);
    }
    if let Some(value) = options.get("top-p") {
        params.top_p = Some(parse_value(value, "top-p")?);
    }
    if let Some(value) = options.get("min-p") {
        params.min_p = Some(parse_value(value, "min-p")?);
    }
    Ok(params)
}

fn verify_command(options: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    let seed = option_value(options, "seed", 20320_u64)?;
    let cases = option_value(options, "cases", 2000_usize)?;
    let mut scratch = Scratch::default();
    let mut checked = 0_usize;
    let mut empty = 0_usize;

    for case in 0..cases {
        let mut random = CounterRng::new(seed, case as u64, 0);
        let vocab = 1 + (random.next_u64() as usize % 128);
        let mut logits = Vec::with_capacity(vocab);
        for token in 0..vocab {
            let value = (random.next_f64() * 36.0 - 18.0) as f32;
            let value = if token == 0 && case % 29 == 0 {
                f32::INFINITY
            } else if token == vocab - 1 && case % 31 == 0 {
                f32::NAN
            } else if token == vocab.saturating_sub(2) && case % 37 == 0 {
                f32::NEG_INFINITY
            } else {
                value
            };
            logits.push(value);
        }

        let mut counts = Vec::new();
        for _ in 0..(random.next_u64() as usize % 7) {
            counts.push((
                random.next_u64() as usize % vocab,
                1 + random.next_u64() as u32 % 4,
            ));
        }
        let mut banned = Vec::new();
        for _ in 0..(random.next_u64() as usize % 5) {
            banned.push(random.next_u64() as usize % vocab);
        }
        let params = generated_params(&mut random, vocab, case);
        let actual = distribution(
            &logits,
            params,
            History {
                counts: &counts,
                banned: &banned,
            },
            &mut scratch,
        );
        let expected = oracle::distribution(
            &logits,
            params,
            History {
                counts: &counts,
                banned: &banned,
            },
        );

        match (actual, expected) {
            (Ok(actual), Ok(expected)) => {
                compare_distributions(case, actual, &expected)?;
                checked += 1;
            }
            (Err(_), Err(_)) => {
                empty += 1;
                checked += 1;
            }
            (actual, expected) => {
                return Err(format!(
                    "case {case} disagreed on empty support: sampler={}, oracle={}",
                    actual.is_err(),
                    expected.is_err()
                )
                .into());
            }
        }
    }

    check_batch_regrouping(seed)?;
    println!(
        "verified {checked} cases with {empty} empty-support cases, probability tolerance {PROBABILITY_TOLERANCE:.1e}, and batch-regrouping reproducibility"
    );
    Ok(())
}

fn generated_params(random: &mut CounterRng, vocab: usize, case: usize) -> SamplingParams {
    let temperature = 0.15 + random.next_f64() * 2.5;
    let repetition_penalty = 0.6 + random.next_f64() * 1.8;
    let presence_penalty = random.next_f64() * 1.5 - 0.75;
    let frequency_penalty = random.next_f64() * 0.6 - 0.3;
    let top_k = if !case.is_multiple_of(4) {
        Some(if case.is_multiple_of(43) {
            0
        } else {
            1 + random.next_u64() as usize % (vocab + 8)
        })
    } else {
        None
    };
    let top_p = if !case.is_multiple_of(3) {
        Some(0.05 + random.next_f64() * 0.95)
    } else {
        None
    };
    let min_p = if !case.is_multiple_of(5) {
        Some(random.next_f64() * 0.8)
    } else {
        None
    };
    SamplingParams {
        temperature,
        repetition_penalty,
        presence_penalty,
        frequency_penalty,
        top_k,
        top_p,
        min_p,
    }
}

fn compare_distributions(
    case: usize,
    actual: &[batched_logit_sampler::TokenProbability],
    expected: &[batched_logit_sampler::TokenProbability],
) -> Result<(), Box<dyn Error>> {
    if actual.len() != expected.len() {
        return Err(format!(
            "case {case} support length differed, sampler={}, oracle={}",
            actual.len(),
            expected.len()
        )
        .into());
    }

    let mut total = 0.0;
    for (actual, expected) in actual.iter().zip(expected) {
        if actual.token_id != expected.token_id {
            return Err(format!(
                "case {case} support token differed, sampler={}, oracle={}",
                actual.token_id, expected.token_id
            )
            .into());
        }
        let difference = (actual.probability - expected.probability).abs();
        if difference > PROBABILITY_TOLERANCE {
            return Err(format!(
                "case {case} probability differed for token {} by {difference:.3e}",
                actual.token_id
            )
            .into());
        }
        total += actual.probability;
    }
    if (total - 1.0).abs() > PROBABILITY_TOLERANCE {
        return Err(format!("case {case} probabilities summed to {total:.16}").into());
    }
    Ok(())
}

fn check_batch_regrouping(seed: u64) -> Result<(), Box<dyn Error>> {
    const SEQUENCES: usize = 9;
    const STEPS: usize = 13;
    let logits: Vec<Vec<f32>> = (0..SEQUENCES)
        .map(|sequence| {
            (0..37)
                .map(|token| {
                    let distance = (token - (sequence * 3) as i32).abs() as f32;
                    6.0 - distance * 0.31 + (token % 5) as f32 * 0.017
                })
                .collect()
        })
        .collect();
    let forward: Vec<usize> = (0..SEQUENCES).collect();
    let mut reverse = forward.clone();
    reverse.reverse();
    let first = run_sequence_order(seed, &logits, &forward, 1, STEPS)?;
    let second = run_sequence_order(seed, &logits, &reverse, 4, STEPS)?;
    if first != second {
        return Err("batch regrouping changed at least one sequence's sampled tokens".into());
    }
    Ok(())
}

fn run_sequence_order(
    seed: u64,
    logits: &[Vec<f32>],
    order: &[usize],
    group_size: usize,
    steps: usize,
) -> Result<Vec<Vec<usize>>, Box<dyn Error>> {
    let mut outputs = vec![Vec::with_capacity(steps); logits.len()];
    let mut histories = vec![Vec::<(usize, u32)>::new(); logits.len()];
    let mut scratches: Vec<Scratch> = (0..logits.len()).map(|_| Scratch::default()).collect();

    for step in 0..steps {
        for group in order.chunks(group_size) {
            for &sequence in group {
                let params = SamplingParams {
                    temperature: 0.72,
                    repetition_penalty: 1.12,
                    presence_penalty: 0.05,
                    frequency_penalty: 0.01,
                    top_k: Some(11),
                    top_p: Some(0.91),
                    min_p: Some(0.02),
                };
                let probabilities = distribution(
                    &logits[sequence],
                    params,
                    History {
                        counts: &histories[sequence],
                        banned: &[0, 1],
                    },
                    &mut scratches[sequence],
                )?;
                let token = sample_prepared(
                    probabilities,
                    CounterRng::new(seed, sequence as u64, step as u64).next_f64(),
                )
                .ok_or_else(|| "batch regrouping produced an empty support".to_owned())?
                .token_id;
                outputs[sequence].push(token);
                if let Some((_, count)) = histories[sequence]
                    .iter_mut()
                    .find(|(history_token, _)| *history_token == token)
                {
                    *count += 1;
                } else {
                    histories[sequence].push((token, 1));
                }
            }
        }
    }
    Ok(outputs)
}

fn bench_command(options: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    let vocab = option_value(options, "vocab", 128_000_usize)?;
    let batch = option_value(options, "batch", 16_usize)?;
    let steps = option_value(options, "steps", 100_usize)?;
    let seed = option_value(options, "seed", 20320_u64)?;
    if vocab == 0 || batch == 0 || steps == 0 {
        return Err("vocab, batch, and steps must be positive".into());
    }

    let mut logits = Vec::with_capacity(batch);
    for sequence in 0..batch {
        let row = (0..vocab)
            .map(|token| {
                let phase = (token.wrapping_mul(31) + sequence.wrapping_mul(17)) % 2048;
                phase as f32 / 128.0 - 8.0
            })
            .collect::<Vec<_>>();
        logits.push(row);
    }
    let mut histories = vec![Vec::<(usize, u32)>::new(); batch];
    let banned: Vec<Vec<usize>> = (0..batch)
        .map(|sequence| vec![sequence % vocab, (sequence + 1) % vocab])
        .collect();
    let mut scratch = Scratch::default();

    let started = Instant::now();
    for step in 0..steps {
        for sequence in 0..batch {
            let params = SamplingParams {
                temperature: 0.8,
                repetition_penalty: 1.08,
                presence_penalty: 0.0,
                frequency_penalty: 0.01,
                top_k: Some(40),
                top_p: Some(0.95),
                min_p: Some(0.01),
            };
            let probabilities = distribution(
                &logits[sequence],
                params,
                History {
                    counts: &histories[sequence],
                    banned: &banned[sequence],
                },
                &mut scratch,
            )?;
            let token = sample_prepared(
                probabilities,
                CounterRng::new(seed, sequence as u64, step as u64).next_f64(),
            )
            .ok_or_else(|| "benchmark distribution has no support".to_owned())?
            .token_id;
            if let Some((_, count)) = histories[sequence]
                .iter_mut()
                .find(|(history_token, _)| *history_token == token)
            {
                *count += 1;
            } else {
                histories[sequence].push((token, 1));
            }
        }
    }
    let elapsed_seconds = started.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
    let samples = batch.saturating_mul(steps);
    let samples_per_second = samples as f64 / elapsed_seconds;
    let allocation_events = scratch.allocation_events();

    if options.contains_key("json") {
        println!(
            "{{\"vocab\":{vocab},\"batch\":{batch},\"steps\":{steps},\"samples\":{samples},\"elapsed_seconds\":{elapsed_seconds:.9},\"samples_per_second\":{samples_per_second:.3},\"scratch_allocation_events\":{allocation_events}}}"
        );
    } else {
        println!("vocabulary size {vocab}");
        println!("batch size {batch}");
        println!("steps {steps}");
        println!("samples {samples}");
        println!("elapsed seconds {elapsed_seconds:.6}");
        println!("samples per second {samples_per_second:.3}");
        println!("scratch allocation events {allocation_events}");
    }
    Ok(())
}

fn option_value<T>(
    options: &HashMap<String, String>,
    key: &str,
    default: T,
) -> Result<T, Box<dyn Error>>
where
    T: FromStr,
    T::Err: Error + 'static,
{
    options
        .get(key)
        .map(|value| parse_value(value, key))
        .unwrap_or(Ok(default))
}

fn parse_value<T>(value: &str, name: &str) -> Result<T, Box<dyn Error>>
where
    T: FromStr,
    T::Err: Error + 'static,
{
    value
        .parse::<T>()
        .map_err(|error| format!("invalid {name} value {value:?}: {error}").into())
}

fn parse_csv<T>(value: &str) -> Result<Vec<T>, Box<dyn Error>>
where
    T: FromStr,
    T::Err: Error + 'static,
{
    value
        .split(',')
        .map(|part| {
            part.parse::<T>()
                .map_err(|error| format!("invalid comma-separated value {part:?}: {error}").into())
        })
        .collect()
}

fn parse_ids(value: &str) -> Result<Vec<usize>, Box<dyn Error>> {
    if value.is_empty() {
        Ok(Vec::new())
    } else {
        parse_csv(value)
    }
}

fn parse_history(value: &str) -> Result<Vec<(usize, u32)>, Box<dyn Error>> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    value
        .split(',')
        .map(|entry| {
            let (token, count) = entry
                .split_once(':')
                .ok_or_else(|| format!("history entry {entry:?} must be token:count"))?;
            Ok((
                parse_value(token, "history token")?,
                parse_value(count, "history count")?,
            ))
        })
        .collect()
}

fn print_help() {
    println!("batched-logit-sampler commands");
    println!("  sample [--logits 2.0,1.0,0.0] [--seed N] [--sequence ID] [--step N]");
    println!("         [--temperature T] [--repetition-penalty R] [--presence-penalty P]");
    println!("         [--frequency-penalty F] [--top-k K] [--top-p P] [--min-p P]");
    println!("         [--history token:count,...] [--ban token,...]");
    println!("  verify [--seed N] [--cases N]");
    println!("  bench [--vocab N] [--batch N] [--steps N] [--seed N] [--json]");
}
