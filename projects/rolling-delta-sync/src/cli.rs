use rdsync::{apply_delta_atomic, DecodeLimits, Delta, MatchStats, Signature};
use std::collections::HashMap;
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Write};
use std::path::PathBuf;

type CliResult<T> = Result<T, Box<dyn Error>>;

const DEFAULT_BLOCK_BYTES: u32 = 4096;
const DEFAULT_SIGNATURE_MEMORY: usize = 256 * 1024 * 1024;

pub fn run() -> CliResult<()> {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        print_usage();
        return Err("missing command".into());
    };
    if command == "--help" || command == "-h" {
        print_usage();
        return Ok(());
    }
    let options = parse_options(args.collect())?;
    if options.contains_key("help") {
        print_usage();
        return Ok(());
    }

    match command.as_str() {
        "signature" => command_signature(&options),
        "delta" => command_delta(&options),
        "apply" => command_apply(&options),
        "verify" => command_verify(&options),
        "bench" => command_bench(&options),
        _ => Err(format!("unknown command {command:?}; run with --help").into()),
    }
}

fn parse_options(args: Vec<String>) -> CliResult<HashMap<String, String>> {
    let mut options = HashMap::new();
    let mut index = 0;
    while index < args.len() {
        let raw = &args[index];
        let option = raw
            .strip_prefix("--")
            .ok_or_else(|| format!("expected an option beginning with --, got {raw:?}"))?;
        if option.is_empty() {
            return Err("empty option name".into());
        }
        let (name, inline_value) = match option.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (option, None),
        };
        if name == "help" {
            options.insert(name.to_owned(), String::new());
            index += 1;
            continue;
        }
        let value = if let Some(value) = inline_value {
            value
        } else {
            index += 1;
            args.get(index)
                .filter(|value| !value.starts_with("--"))
                .cloned()
                .ok_or_else(|| format!("option --{name} requires a value"))?
        };
        if options.insert(name.to_owned(), value).is_some() {
            return Err(format!("option --{name} was supplied more than once").into());
        }
        index += 1;
    }
    Ok(options)
}

fn required<'a>(options: &'a HashMap<String, String>, name: &str) -> CliResult<&'a str> {
    options
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("missing required option --{name}").into())
}

fn number<T>(options: &HashMap<String, String>, name: &str, default: T) -> CliResult<T>
where
    T: std::str::FromStr,
    T::Err: Error + 'static,
{
    options
        .get(name)
        .map(|raw| {
            raw.parse::<T>()
                .map_err(|error| Box::new(error) as Box<dyn Error>)
        })
        .unwrap_or_else(|| Ok(default))
}

fn command_signature(options: &HashMap<String, String>) -> CliResult<()> {
    let basis_path = required(options, "basis")?;
    let output_path = required(options, "out")?;
    let block_bytes = number(options, "block-bytes", DEFAULT_BLOCK_BYTES)?;
    let max_memory_mib = number(options, "max-signature-mib", 256_u64)?;
    let max_memory = usize::try_from(
        max_memory_mib
            .checked_mul(1024 * 1024)
            .ok_or("memory limit overflow")?,
    )?;
    let basis = File::open(basis_path)?;
    let signature = Signature::build(BufReader::new(basis), block_bytes, max_memory)?;
    let mut output = File::create(output_path)?;
    signature.write_to(&mut output)?;
    println!(
        "basis_bytes={} blocks={} block_bytes={} signature_memory_bytes={}",
        signature.basis_len(),
        signature.block_count(),
        signature.block_size(),
        signature.estimated_memory_bytes()
    );
    Ok(())
}

fn command_delta(options: &HashMap<String, String>) -> CliResult<()> {
    let signature_file = File::open(required(options, "signature")?)?;
    let signature = Signature::read_from(BufReader::new(signature_file), DEFAULT_SIGNATURE_MEMORY)?;
    let target = fs::read(required(options, "target")?)?;
    let (delta, stats) = Delta::create(&signature, &target)?;
    let mut output = File::create(required(options, "out")?)?;
    delta.write_to(&mut output)?;
    output.flush()?;
    print_delta_stats(&stats, target.len(), output.metadata()?.len());
    Ok(())
}

fn command_apply(options: &HashMap<String, String>) -> CliResult<()> {
    let basis = PathBuf::from(required(options, "basis")?);
    let delta = PathBuf::from(required(options, "delta")?);
    let output = PathBuf::from(required(options, "out")?);
    let stats = apply_delta_atomic(&basis, &delta, &output, DecodeLimits::default())?;
    println!("published_bytes={}", stats.output_bytes);
    Ok(())
}

fn command_verify(options: &HashMap<String, String>) -> CliResult<()> {
    let seed = number(options, "seed", 50_u64)?;
    let cases = number(options, "cases", 1000_usize)?;
    let block_bytes = number(options, "block-bytes", DEFAULT_BLOCK_BYTES)?;
    if block_bytes == 0 {
        return Err("--block-bytes must be positive".into());
    }

    let mut rng = Generator::new(seed);
    for case in 0..cases {
        let basis_len = rng.range(0, 16 * 1024);
        let basis = generated_bytes(&mut rng, basis_len);
        let target = edited_target(&basis, case % 3, &mut rng);
        let signature =
            Signature::build(Cursor::new(&basis), block_bytes, DEFAULT_SIGNATURE_MEMORY)?;
        let (delta, _) = Delta::create(&signature, &target)?;
        let mut reconstructed = Vec::with_capacity(target.len());
        delta.apply(&mut Cursor::new(&basis), &mut reconstructed)?;
        if reconstructed != target {
            return Err(format!("case {case} reconstructed different bytes").into());
        }
    }

    verify_rejections(block_bytes, seed ^ 0xa5a5_5a5a)?;
    println!("verified_cases={cases} wrong_basis=rejected corrupted_instruction=rejected");
    Ok(())
}

fn verify_rejections(block_bytes: u32, seed: u64) -> CliResult<()> {
    let mut rng = Generator::new(seed);
    let basis = generated_bytes(&mut rng, block_bytes as usize * 4 + 17);
    let mut target = basis.clone();
    target.splice(5..5, b"inserted verification bytes".iter().copied());
    let signature = Signature::build(Cursor::new(&basis), block_bytes, DEFAULT_SIGNATURE_MEMORY)?;
    let (delta, _) = Delta::create(&signature, &target)?;

    let mut wrong_basis = basis.clone();
    wrong_basis[0] ^= 0x5a;
    let mut rejected_output = Vec::new();
    if delta
        .apply(&mut Cursor::new(&wrong_basis), &mut rejected_output)
        .is_ok()
    {
        return Err("delta unexpectedly accepted a wrong basis".into());
    }

    let mut encoded = Vec::new();
    delta.write_to(&mut encoded)?;
    if encoded.len() <= 48 {
        return Err("non-empty verification target produced no instruction".into());
    }
    encoded[48] = 0xfe;
    if Delta::read_from(Cursor::new(encoded), DecodeLimits::default()).is_ok() {
        return Err("decoder unexpectedly accepted a corrupted instruction opcode".into());
    }
    Ok(())
}

fn command_bench(options: &HashMap<String, String>) -> CliResult<()> {
    let basis_mib = number(options, "basis-mib", 64_u64)?;
    let edit_percent = number(options, "edit-percent", 1_u64)?;
    let block_bytes = number(options, "block-bytes", DEFAULT_BLOCK_BYTES)?;
    if block_bytes == 0 || edit_percent > 100 {
        return Err("--block-bytes must be positive and --edit-percent must be at most 100".into());
    }
    let basis_len = usize::try_from(
        basis_mib
            .checked_mul(1024 * 1024)
            .ok_or("basis size overflow")?,
    )?;
    let mut rng = Generator::new(0x726f_6c6c_696e_672d ^ basis_mib ^ edit_percent);
    let basis = generated_bytes(&mut rng, basis_len);
    let changed_bytes = basis_len.saturating_mul(edit_percent as usize) / 100;
    let target = benchmark_edits(&basis, changed_bytes, &mut rng);

    let signature = Signature::build(Cursor::new(&basis), block_bytes, DEFAULT_SIGNATURE_MEMORY)?;
    let (delta, stats) = Delta::create(&signature, &target)?;
    let mut encoded = Vec::new();
    delta.write_to(&mut encoded)?;

    let mut reconstructed = Vec::with_capacity(target.len());
    delta.apply(&mut Cursor::new(&basis), &mut reconstructed)?;
    if reconstructed != target {
        return Err("benchmark reconstruction differed from target".into());
    }
    // The matcher's accounting includes the signature table, target, and
    // retained instructions. Add the simultaneously live basis, encoded
    // delta, and verification output buffers.
    let peak_buffer_bytes = stats
        .peak_buffer_bytes
        .saturating_add(basis.len() as u64)
        .saturating_add(encoded.len() as u64)
        .saturating_add(reconstructed.len() as u64);
    let saved_percent = if target.is_empty() {
        0.0
    } else {
        (1.0 - encoded.len() as f64 / target.len() as f64) * 100.0
    };
    println!(
        "basis_bytes={} target_bytes={} delta_bytes={} transfer_savings_percent={:.2} peak_buffer_bytes={} weak_collisions={} instructions={} copy_bytes={} literal_bytes={}",
        basis.len(),
        target.len(),
        encoded.len(),
        saved_percent,
        peak_buffer_bytes,
        stats.weak_collisions,
        stats.instruction_count,
        stats.copy_bytes,
        stats.literal_bytes
    );
    Ok(())
}

fn print_delta_stats(stats: &MatchStats, target_bytes: usize, delta_bytes: u64) {
    println!(
        "target_bytes={target_bytes} delta_bytes={delta_bytes} instructions={} copy_bytes={} literal_bytes={} weak_checks={} weak_hits={} weak_collisions={} strong_hashes={} peak_buffer_bytes={}",
        stats.instruction_count,
        stats.copy_bytes,
        stats.literal_bytes,
        stats.weak_checks,
        stats.weak_hits,
        stats.weak_collisions,
        stats.strong_hashes,
        stats.peak_buffer_bytes
    );
}

fn benchmark_edits(basis: &[u8], changed_bytes: usize, rng: &mut Generator) -> Vec<u8> {
    if basis.is_empty() || changed_bytes == 0 {
        return basis.to_vec();
    }
    let each = (changed_bytes / 3).max(1);
    let mut target = basis.to_vec();
    let delete_len = each.min(target.len() / 8).max(1).min(target.len());
    let delete_start = target.len() / 3;
    target.drain(delete_start..delete_start + delete_len);

    if target.len() > 2 {
        let move_len = each.min(target.len() / 8).max(1).min(target.len() / 2);
        let move_start = target.len() / 2;
        let segment: Vec<u8> = target.drain(move_start..move_start + move_len).collect();
        target.splice(0..0, segment);
    }

    let insert_len = each.min(basis.len() / 8).max(1);
    let inserted = generated_bytes(rng, insert_len);
    let insert_at = target.len() / 2;
    target.splice(insert_at..insert_at, inserted);
    target
}

fn edited_target(basis: &[u8], operation: usize, rng: &mut Generator) -> Vec<u8> {
    let mut target = basis.to_vec();
    match operation {
        0 => {
            let at = rng.range(0, target.len() + 1);
            let amount = rng.range(1, 128);
            target.splice(at..at, generated_bytes(rng, amount));
        }
        1 if !target.is_empty() => {
            let start = rng.range(0, target.len());
            let amount = rng.range(1, target.len() - start + 1);
            target.drain(start..start + amount);
        }
        2 if target.len() > 1 => {
            let start = rng.range(0, target.len() - 1);
            let amount = rng
                .range(1, target.len() - start + 1)
                .min(target.len() / 2)
                .max(1);
            let segment: Vec<u8> = target.drain(start..start + amount).collect();
            let at = rng.range(0, target.len() + 1);
            target.splice(at..at, segment);
        }
        _ => {}
    }
    target
}

fn generated_bytes(rng: &mut Generator, len: usize) -> Vec<u8> {
    (0..len).map(|_| rng.next() as u8).collect()
}

struct Generator(u64);

impl Generator {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn range(&mut self, start: usize, end: usize) -> usize {
        debug_assert!(start < end);
        start + (self.next() as usize % (end - start))
    }
}

fn print_usage() {
    println!(
        "Usage:\n  rolling-delta-sync signature --basis PATH --out PATH [--block-bytes N] [--max-signature-mib N]\n  rolling-delta-sync delta --signature PATH --target PATH --out PATH\n  rolling-delta-sync apply --basis PATH --delta PATH --out PATH\n  rolling-delta-sync verify [--seed N] [--cases N] [--block-bytes N]\n  rolling-delta-sync bench [--basis-mib N] [--edit-percent N] [--block-bytes N]"
    );
}
