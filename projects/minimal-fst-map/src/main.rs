use minimal_fst_map::{write_artifact, Builder, DuplicatePolicy, MappedFst};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::fs;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<()> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or("expected build, query, or verify")?;
    let options = parse_options(args.collect())?;
    match command.as_str() {
        "build" => build_command(&options),
        "query" => query_command(&options),
        "verify" => verify_command(&options),
        _ => Err(format!("unknown command {command:?}; expected build, query, or verify").into()),
    }
}

fn parse_options(args: Vec<String>) -> Result<BTreeMap<String, String>> {
    let mut parsed = BTreeMap::new();
    let mut cursor = 0;
    while cursor < args.len() {
        let name = &args[cursor];
        if !name.starts_with("--") {
            return Err(format!("unexpected positional argument {name:?}").into());
        }
        if name == "--json" {
            if parsed.insert(name.clone(), String::from("true")).is_some() {
                return Err(format!("option {name} was supplied more than once").into());
            }
            cursor += 1;
            continue;
        }
        let value = args
            .get(cursor + 1)
            .ok_or_else(|| format!("option {name} requires a value"))?;
        if value.starts_with("--") {
            return Err(format!("option {name} requires a value").into());
        }
        if parsed.insert(name.clone(), value.clone()).is_some() {
            return Err(format!("option {name} was supplied more than once").into());
        }
        cursor += 2;
    }
    Ok(parsed)
}

fn check_options(options: &BTreeMap<String, String>, allowed: &[&str]) -> Result<()> {
    for name in options.keys() {
        if !allowed.contains(&name.as_str()) {
            return Err(format!("unknown option {name}").into());
        }
    }
    Ok(())
}

fn required<'a>(options: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str> {
    options
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("missing required option {name}").into())
}

fn build_command(options: &BTreeMap<String, String>) -> Result<()> {
    check_options(options, &["--input", "--output"])?;
    let input = required(options, "--input")?;
    let output = required(options, "--output")?;
    let input_text = fs::read_to_string(input)?;
    let mut builder = Builder::new(DuplicatePolicy::Reject);
    let mut rows = 0_u64;
    for (line_number, line) in input_text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key_hex, value_text) = line.split_once('\t').ok_or_else(|| {
            format!(
                "line {} must contain key hex, a tab, and a value",
                line_number + 1
            )
        })?;
        let key = decode_hex(key_hex)?;
        let value = value_text.parse::<u64>().map_err(|error| {
            format!(
                "line {} has an invalid unsigned value: {error}",
                line_number + 1
            )
        })?;
        builder.push(&key, value)?;
        rows = rows.checked_add(1).ok_or("input row count overflow")?;
    }
    let fst = builder.finish()?;
    write_artifact(output, &fst)?;
    let artifact = MappedFst::open(output)?;
    let stats = artifact.stats();
    println!(
        "built {rows} keys: {} states, {} arcs, {} bytes at {}",
        stats.states, stats.arcs, stats.artifact_bytes, output
    );
    Ok(())
}

fn query_command(options: &BTreeMap<String, String>) -> Result<()> {
    check_options(
        options,
        &[
            "--artifact",
            "--key-hex",
            "--prefix-hex",
            "--after-hex",
            "--limit",
        ],
    )?;
    let artifact = MappedFst::open(required(options, "--artifact")?)?;
    match (options.get("--key-hex"), options.get("--prefix-hex")) {
        (Some(key_hex), None) => {
            if options.contains_key("--after-hex") || options.contains_key("--limit") {
                return Err("--after-hex and --limit are only valid with --prefix-hex".into());
            }
            let key = decode_hex(key_hex)?;
            match artifact.lookup(&key)? {
                Some(value) => println!("{}\t{value}", encode_hex(&key)),
                None => println!("NOT_FOUND"),
            }
        }
        (None, Some(prefix_hex)) => {
            let prefix = decode_hex(prefix_hex)?;
            let after = options
                .get("--after-hex")
                .map(|value| decode_hex(value))
                .transpose()?;
            let limit = options
                .get("--limit")
                .map(|value| value.parse::<usize>())
                .transpose()?
                .unwrap_or(100);
            let entries = artifact.prefix_page(&prefix, after.as_deref(), limit)?;
            for (key, value) in entries {
                println!("{}\t{value}", encode_hex(&key));
            }
        }
        (Some(_), Some(_)) => return Err("choose either --key-hex or --prefix-hex".into()),
        (None, None) => return Err("provide --key-hex or --prefix-hex".into()),
    }
    Ok(())
}

fn verify_command(options: &BTreeMap<String, String>) -> Result<()> {
    check_options(options, &["--seed", "--keys", "--corruptions", "--json"])?;
    let seed = parse_option(options, "--seed", 49_u64)?;
    let key_count = parse_option(options, "--keys", 100_000_usize)?;
    let corruptions = parse_option(options, "--corruptions", 100_usize)?;
    let reference = generated_dictionary(seed, key_count)?;
    let mut builder = Builder::new(DuplicatePolicy::Reject);
    for (key, value) in &reference {
        builder.push(key, *value)?;
    }
    let data = builder.finish()?;
    let mut second_builder = Builder::new(DuplicatePolicy::Reject);
    for (key, value) in &reference {
        second_builder.push(key, *value)?;
    }
    let second_data = second_builder.finish()?;
    let scratch = Scratch::create(seed)?;
    let first_path = scratch.path.join("first.mfst");
    let second_path = scratch.path.join("second.mfst");
    write_artifact(&first_path, &data)?;
    write_artifact(&second_path, &second_data)?;
    let first_bytes = fs::read(&first_path)?;
    let second_bytes = fs::read(&second_path)?;
    let deterministic = first_bytes == second_bytes;
    if !deterministic {
        return Err("builder emitted different bytes for identical input".into());
    }

    let mapped = MappedFst::open(&first_path)?;
    let mut checked_lookups = 0_u64;
    for (key, expected) in &reference {
        let actual = mapped.lookup(key)?;
        if actual != Some(*expected) {
            return Err(format!(
                "lookup mismatch for {}: got {actual:?}, expected {expected}",
                encode_hex(key)
            )
            .into());
        }
        checked_lookups += 1;
    }
    for key in missing_keys(&reference, seed, 128) {
        if mapped.lookup(&key)?.is_some() {
            return Err(format!("absent key unexpectedly matched: {}", encode_hex(&key)).into());
        }
        checked_lookups += 1;
    }

    let page_size = 257;
    let full_prefix = Vec::new();
    let all_expected: Vec<_> = reference
        .iter()
        .map(|(key, value)| (key.clone(), *value))
        .collect();
    let iterated: Vec<_> = mapped.entries().collect();
    if iterated != all_expected {
        return Err("lexicographic iteration disagrees with BTreeMap".into());
    }
    let all_actual = collect_prefix(&mapped, &full_prefix, page_size)?;
    if all_actual != all_expected {
        return Err("full lexicographic prefix enumeration disagrees with BTreeMap".into());
    }

    let mut prefixes = BTreeSet::new();
    for key in reference.keys() {
        for prefix_len in 0..=key.len() {
            prefixes.insert(key[..prefix_len].to_vec());
        }
    }
    for prefix in &prefixes {
        let expected = reference_prefix(&reference, prefix);
        let actual = collect_prefix(&mapped, prefix, page_size)?;
        if actual != expected {
            return Err(format!("prefix mismatch for {}", encode_hex(prefix)).into());
        }
    }
    let prefix_queries = prefixes.len() as u64;

    let (invalid_offsets_rejected, checksums_rejected) =
        verify_corruptions(&first_bytes, corruptions)?;
    let stats = mapped.stats();
    if options.contains_key("--json") {
        println!(
            "{{\"seed\":{seed},\"keys\":{},\"lookups_checked\":{checked_lookups},\"prefix_queries_checked\":{prefix_queries},\"exact_reference_agreement\":true,\"deterministic_artifact_bytes\":true,\"invalid_offsets_rejected\":{invalid_offsets_rejected},\"checksums_rejected\":{checksums_rejected},\"states\":{},\"arcs\":{},\"artifact_bytes\":{}}}",
            reference.len(), stats.states, stats.arcs, stats.artifact_bytes
        );
    } else {
        println!(
            "verified {} keys with exact BTreeMap agreement",
            reference.len()
        );
        println!("checked {checked_lookups} lookups and {prefix_queries} prefix queries");
        println!("deterministic artifact bytes: yes");
        println!("rejected {invalid_offsets_rejected} invalid offsets and {checksums_rejected} checksum corruptions");
        println!(
            "artifact: {} states, {} arcs, {} bytes",
            stats.states, stats.arcs, stats.artifact_bytes
        );
    }
    Ok(())
}

fn parse_option<T>(options: &BTreeMap<String, String>, name: &str, default: T) -> Result<T>
where
    T: std::str::FromStr,
    T::Err: Error + 'static,
{
    options
        .get(name)
        .map(|value| {
            value
                .parse::<T>()
                .map_err(|error| Box::new(error) as Box<dyn Error>)
        })
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn generated_dictionary(seed: u64, count: usize) -> Result<BTreeMap<Vec<u8>, u64>> {
    let mut result = BTreeMap::new();
    if count == 0 {
        return Ok(result);
    }
    let mut state = seed;
    result.insert(Vec::new(), next_random(&mut state));
    for index in 1..count {
        let numeric_key = u64::try_from(index).map_err(|_| "key index exceeds u64")?;
        result.insert(generated_key(numeric_key), next_random(&mut state));
    }
    Ok(result)
}

fn generated_key(index: u64) -> Vec<u8> {
    if index == 0 {
        Vec::new()
    } else {
        index.to_be_bytes().to_vec()
    }
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn missing_keys(reference: &BTreeMap<Vec<u8>, u64>, seed: u64, count: usize) -> Vec<Vec<u8>> {
    let mut result = Vec::with_capacity(count);
    let mut state = seed ^ 0xa5a5_5a5a_d3c4_b2e1;
    while result.len() < count {
        let candidate = next_random(&mut state).to_be_bytes().to_vec();
        if !reference.contains_key(&candidate) {
            result.push(candidate);
        }
    }
    result
}

fn collect_prefix(
    mapped: &MappedFst,
    prefix: &[u8],
    page_size: usize,
) -> Result<Vec<(Vec<u8>, u64)>> {
    let mut result = Vec::new();
    let mut after: Option<Vec<u8>> = None;
    loop {
        let page = mapped.prefix_page(prefix, after.as_deref(), page_size)?;
        if page.is_empty() {
            break;
        }
        let page_len = page.len();
        after = page.last().map(|(key, _)| key.clone());
        result.extend(page);
        if page_len < page_size {
            break;
        }
    }
    Ok(result)
}

fn reference_prefix(reference: &BTreeMap<Vec<u8>, u64>, prefix: &[u8]) -> Vec<(Vec<u8>, u64)> {
    reference
        .range(prefix.to_vec()..)
        .take_while(|(key, _)| key.starts_with(prefix))
        .map(|(key, value)| (key.clone(), *value))
        .collect()
}

fn verify_corruptions(bytes: &[u8], count: usize) -> Result<(usize, usize)> {
    if bytes.len() < 80 {
        return Err("artifact is shorter than its fixed header".into());
    }
    let mut offset_rejections = 0;
    let mut checksum_rejections = 0;
    for index in 0..count {
        if index % 2 == 0 {
            let mut corrupted = bytes.to_vec();
            let payload_index = 80 + (index % (bytes.len() - 80));
            corrupted[payload_index] ^= 1 << (index % 8);
            let error = rejected_artifact(
                corrupted,
                "payload corruption with stale checksum must be rejected",
            )?;
            if !error.to_ascii_lowercase().contains("checksum") {
                return Err(format!(
                    "payload corruption was rejected for the wrong reason: {error}"
                )
                .into());
            }
            checksum_rejections += 1;
        } else {
            let mut corrupted = bytes.to_vec();
            let invalid_offset = u64::MAX - u64::try_from(index).unwrap_or(0);
            corrupted[56..64].copy_from_slice(&invalid_offset.to_le_bytes());
            update_checksum(&mut corrupted);
            rejected_artifact(
                corrupted,
                "out-of-bounds arc offset with valid checksum must be rejected",
            )?;
            offset_rejections += 1;
        }
    }
    Ok((offset_rejections, checksum_rejections))
}

fn rejected_artifact(bytes: Vec<u8>, expectation: &str) -> Result<String> {
    match MappedFst::from_bytes(bytes) {
        Ok(_) => Err(expectation.into()),
        Err(error) => Ok(error.to_string()),
    }
}

fn update_checksum(bytes: &mut [u8]) {
    bytes[72..76].fill(0);
    let checksum = crc32fast::hash(bytes);
    bytes[72..76].copy_from_slice(&checksum.to_le_bytes());
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn create(seed: u64) -> Result<Self> {
        let current = env::current_dir()?;
        for attempt in 0..100_u32 {
            let path = current.join(format!(
                ".minimal-fst-map-verify-{}-{seed}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err("could not allocate a unique verifier scratch directory".into())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn decode_hex(input: &str) -> Result<Vec<u8>> {
    if !input.is_ascii() {
        return Err("hex byte strings must use ASCII digits".into());
    }
    if !input.len().is_multiple_of(2) {
        return Err("hex byte strings must contain an even number of digits".into());
    }
    let mut bytes = Vec::with_capacity(input.len() / 2);
    for index in (0..input.len()).step_by(2) {
        bytes.push(u8::from_str_radix(&input[index..index + 2], 16)?);
    }
    Ok(bytes)
}

fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}
