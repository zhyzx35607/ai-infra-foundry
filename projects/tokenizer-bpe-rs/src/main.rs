use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fmt::Display;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::str::FromStr;
use std::time::Instant;
use tokenizer_bpe_rs::format;
use tokenizer_bpe_rs::{read_corpus, seeded_corpus, train, Artifact, CorpusLimits, Encoder};

const DEFAULT_MAX_LINES: usize = 1_000_000;
const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;

fn usage() -> &'static str {
    "usage:\n\
     tokenizer-bpe train <corpus> <artifact> <vocab-size> [max-lines] [max-bytes]\n\
       [--min-frequency N] [--max-lines N] [--max-bytes N] [--max-line-bytes N]\n\
     tokenizer-bpe encode <artifact> <text>\n\
     tokenizer-bpe decode <artifact> <comma-separated-ids>\n\
     tokenizer-bpe benchmark [seed] [lines] [line-bytes] [vocab-size]\n\
       [--seed N] [--lines N] [--line-bytes N] [--vocab-size N]"
}

fn parse_value<T>(value: &str, name: &str) -> Result<T, Box<dyn Error>>
where
    T: FromStr,
    T::Err: Display,
{
    value
        .parse::<T>()
        .map_err(|error| format!("invalid {name} '{value}': {error}").into())
}

fn missing_value(flag: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("missing value after {flag}"),
    )
}

fn load_artifact(path: &str) -> Result<Artifact, Box<dyn Error>> {
    let input = BufReader::new(File::open(path)?);
    Ok(format::load(input)?)
}

fn command_train(args: &[String]) -> Result<(), Box<dyn Error>> {
    if args.len() < 3 {
        return Err(format!(
            "{}\n{}",
            usage(),
            "train requires corpus, artifact, and vocab-size"
        )
        .into());
    }

    let corpus_path = &args[0];
    let artifact_path = &args[1];
    let vocab_size: u32 = parse_value(&args[2], "vocabulary size")?;
    let mut max_lines = DEFAULT_MAX_LINES;
    let mut max_bytes = DEFAULT_MAX_BYTES;
    let mut max_line_bytes = DEFAULT_MAX_LINE_BYTES;
    let mut min_frequency = 2u64;
    let mut positional_limits = Vec::new();
    let mut seen_flags = BTreeMap::new();

    let mut index = 3;
    while index < args.len() {
        let arg = &args[index];
        if arg.starts_with("--") {
            let value = args.get(index + 1).ok_or_else(|| missing_value(arg))?;
            if seen_flags.insert(arg.as_str(), ()).is_some() {
                return Err(format!("{arg} may only be specified once").into());
            }
            match arg.as_str() {
                "--max-lines" => max_lines = parse_value(value, "max-lines")?,
                "--max-bytes" => max_bytes = parse_value(value, "max-bytes")?,
                "--max-line-bytes" => max_line_bytes = parse_value(value, "max-line-bytes")?,
                "--min-frequency" => min_frequency = parse_value(value, "min-frequency")?,
                _ => return Err(format!("unknown train option '{arg}'\n{}", usage()).into()),
            }
            index += 2;
        } else {
            positional_limits.push(arg);
            index += 1;
        }
    }

    if positional_limits.len() > 2 {
        return Err(format!("too many positional train arguments\n{}", usage()).into());
    }
    if !positional_limits.is_empty() && seen_flags.contains_key("--max-lines") {
        return Err("max-lines was specified both positionally and with --max-lines".into());
    }
    if positional_limits.len() > 1 && seen_flags.contains_key("--max-bytes") {
        return Err("max-bytes was specified both positionally and with --max-bytes".into());
    }
    if let Some(value) = positional_limits.first() {
        max_lines = parse_value(value, "max-lines")?;
    }
    if let Some(value) = positional_limits.get(1) {
        max_bytes = parse_value(value, "max-bytes")?;
    }

    let corpus = read_corpus(
        BufReader::new(File::open(corpus_path)?),
        CorpusLimits {
            max_lines,
            max_bytes,
            max_line_bytes,
        },
    )?;
    let artifact = train(&corpus, vocab_size, min_frequency);
    let mut output = File::create(artifact_path)?;
    format::save(&artifact, &mut output)?;
    eprintln!(
        "trained {} lines, {} bytes, {} merges",
        corpus.len(),
        corpus.iter().map(Vec::len).sum::<usize>(),
        artifact.merges.len()
    );
    Ok(())
}

fn command_encode(args: &[String]) -> Result<(), Box<dyn Error>> {
    if args.len() != 2 {
        return Err(format!("{}\n{}", usage(), "encode requires an artifact and text").into());
    }
    let artifact = load_artifact(&args[0])?;
    let ids = artifact.encode(args[1].as_bytes());
    let output = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    println!("{output}");
    Ok(())
}

fn command_decode(args: &[String]) -> Result<(), Box<dyn Error>> {
    if args.len() != 2 {
        return Err(format!(
            "{}\n{}",
            usage(),
            "decode requires an artifact and token IDs"
        )
        .into());
    }
    let artifact = load_artifact(&args[0])?;
    let ids = if args[1].is_empty() {
        Vec::new()
    } else {
        args[1]
            .split(',')
            .map(|value| parse_value::<u32>(value, "token ID"))
            .collect::<Result<Vec<_>, _>>()?
    };
    io::stdout().write_all(&artifact.decode(&ids)?)?;
    Ok(())
}

fn command_benchmark(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut positional = Vec::new();
    let mut options = BTreeMap::<String, String>::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg.starts_with("--") {
            let value = args.get(index + 1).ok_or_else(|| missing_value(arg))?;
            if !matches!(
                arg.as_str(),
                "--seed" | "--lines" | "--line-bytes" | "--vocab-size"
            ) {
                return Err(format!("unknown benchmark option '{arg}'\n{}", usage()).into());
            }
            if options.insert(arg.clone(), value.clone()).is_some() {
                return Err(format!("{arg} may only be specified once").into());
            }
            index += 2;
        } else {
            positional.push(arg.as_str());
            index += 1;
        }
    }
    if positional.len() > 4 {
        return Err(format!("too many positional benchmark arguments\n{}", usage()).into());
    }

    let positional_value = |position: usize| positional.get(position).copied();
    let option_value = |name: &str, position: usize| {
        options
            .get(name)
            .map(String::as_str)
            .or_else(|| positional_value(position))
    };
    let seed = option_value("--seed", 0)
        .map(|value| parse_value(value, "seed"))
        .transpose()?
        .unwrap_or(42u64);
    let lines = option_value("--lines", 1)
        .map(|value| parse_value(value, "line count"))
        .transpose()?
        .unwrap_or(10_000usize);
    let line_bytes = option_value("--line-bytes", 2)
        .map(|value| parse_value(value, "line byte length"))
        .transpose()?
        .unwrap_or(128usize);
    let vocab_size = option_value("--vocab-size", 3)
        .map(|value| parse_value(value, "vocabulary size"))
        .transpose()?
        .unwrap_or(320u32);

    let corpus = seeded_corpus(seed, lines, line_bytes);
    let bytes = corpus.iter().map(Vec::len).sum::<usize>();
    let start = Instant::now();
    let artifact = train(&corpus, vocab_size, 2);
    let train_seconds = start.elapsed().as_secs_f64();

    let encoder = Encoder::new(&artifact)?;
    let start = Instant::now();
    let fast_outputs = corpus
        .iter()
        .map(|line| encoder.encode(line))
        .collect::<Vec<_>>();
    let fast_seconds = start.elapsed().as_secs_f64();

    let start = Instant::now();
    let mut reference_tokens = 0usize;
    for (line_index, line) in corpus.iter().enumerate() {
        let output = reference_encode(&artifact, line);
        if output != fast_outputs[line_index] {
            return Err(format!("reference output mismatch on corpus line {line_index}").into());
        }
        reference_tokens += output.len();
    }
    let reference_seconds = start.elapsed().as_secs_f64();
    let fast_tokens = fast_outputs.iter().map(Vec::len).sum::<usize>();
    if fast_tokens != reference_tokens {
        return Err("reference token count mismatch".into());
    }

    println!(
        "seed={seed} lines={lines} bytes={bytes} vocab={} merges={} tokens={fast_tokens} reference_tokens={reference_tokens} equivalence=true train_bytes_per_sec={:.0} encode_bytes_per_sec={:.0} reference_encode_bytes_per_sec={:.0}",
        artifact.vocab_size,
        artifact.merges.len(),
        bytes as f64 / train_seconds.max(f64::MIN_POSITIVE),
        bytes as f64 / fast_seconds.max(f64::MIN_POSITIVE),
        bytes as f64 / reference_seconds.max(f64::MIN_POSITIVE),
    );
    Ok(())
}

fn reference_encode(artifact: &Artifact, input: &[u8]) -> Vec<u32> {
    let mut output = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < input.len() {
        if input[index].is_ascii_whitespace() {
            if start < index {
                encode_reference_piece(artifact, &input[start..index], &mut output);
            }
            encode_reference_piece(artifact, &input[index..index + 1], &mut output);
            index += 1;
            start = index;
        } else {
            index += 1;
        }
    }
    if start < input.len() {
        encode_reference_piece(artifact, &input[start..], &mut output);
    }
    output
}

fn encode_reference_piece(artifact: &Artifact, bytes: &[u8], output: &mut Vec<u32>) {
    let mut ids = bytes
        .iter()
        .map(|byte| u32::from(*byte))
        .collect::<Vec<_>>();
    for merge in &artifact.merges {
        let mut next = Vec::with_capacity(ids.len());
        let mut index = 0;
        while index < ids.len() {
            if index + 1 < ids.len() && ids[index] == merge.left && ids[index + 1] == merge.right {
                next.push(merge.id);
                index += 2;
            } else {
                next.push(ids[index]);
                index += 1;
            }
        }
        ids = next;
    }
    output.extend(ids);
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        return Err(usage().into());
    };
    let remaining = args.collect::<Vec<_>>();
    match command.as_str() {
        "train" => command_train(&remaining),
        "encode" => command_encode(&remaining),
        "decode" => command_decode(&remaining),
        "benchmark" => command_benchmark(&remaining),
        _ => Err(format!("unknown command '{command}'\n{}", usage()).into()),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
