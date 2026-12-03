use adaptive_bitmap_core::{benchmarks, codec, BitmapSet, Container, Run};
use std::collections::BTreeSet;
use std::env;
use std::error::Error;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn value(&mut self) -> u32 {
        let high = (self.next() as u32) & 0xff;
        let low = (self.next() as u32) & 0xffff;
        (high << 16) | low
    }
}

fn check_set(bitmap: &BitmapSet, reference: &BTreeSet<u32>, rng: &mut Rng) -> Result<(), String> {
    if bitmap.cardinality() != reference.len() as u64 {
        return Err(format!(
            "cardinality mismatch: bitmap={} reference={}",
            bitmap.cardinality(),
            reference.len()
        ));
    }
    for value in reference {
        if !bitmap.contains(*value) {
            return Err(format!("missing value {value}"));
        }
    }
    for _ in 0..16 {
        let query = rng.value();
        let expected_rank = reference.range(..=query).count() as u64;
        if bitmap.rank(query) != expected_rank {
            return Err(format!("rank mismatch at {query}"));
        }
        let index = rng.next() % (reference.len() as u64 + 2);
        let expected = reference.iter().nth(index as usize).copied();
        if bitmap.select(index) != expected {
            return Err(format!("select mismatch at index {index}"));
        }
    }
    Ok(())
}

fn check_set_operation(
    actual: &BitmapSet,
    expected: &BTreeSet<u32>,
    name: &str,
    rng: &mut Rng,
) -> Result<(), String> {
    if actual.cardinality() != expected.len() as u64 {
        return Err(format!("{name} cardinality mismatch"));
    }
    for value in expected {
        if !actual.contains(*value) {
            return Err(format!("{name} missing value {value}"));
        }
    }
    for _ in 0..32 {
        let query = rng.value();
        if actual.contains(query) != expected.contains(&query) {
            return Err(format!("{name} membership mismatch at {query}"));
        }
    }
    Ok(())
}

fn verify_roundtrips() -> Result<(), Box<dyn Error>> {
    let mut words = vec![0u64; 1024];
    for low in (0..65_536usize).step_by(2) {
        words[low / 64] |= 1u64 << (low % 64);
    }
    let samples = vec![
        ("array", Container::Array(vec![1, 10, 100, 1000])),
        (
            "run",
            Container::Run(vec![Run {
                start: 100,
                len: 1000,
            }]),
        ),
        ("bitmap", Container::Bitmap(words)),
    ];
    for (index, (name, container)) in samples.into_iter().enumerate() {
        let set = BitmapSet::from_containers(vec![((index as u16) * 3 + 1, container)])?;
        let bytes = codec::encode(&set);
        let decoded = codec::decode(&bytes)?;
        if decoded != set {
            return Err(format!("{name} codec roundtrip changed the set").into());
        }
        let mut bad_declared_length = bytes.clone();
        bad_declared_length[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        if codec::decode(&bad_declared_length).is_ok() {
            return Err(format!("{name} decoder accepted an invalid declared length").into());
        }
        let mut bad_body_length = bytes.clone();
        bad_body_length[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        if codec::decode(&bad_body_length).is_ok() {
            return Err(format!("{name} decoder accepted an invalid body length").into());
        }
        for length in 0..bytes.len() {
            if codec::decode(&bytes[..length]).is_ok() {
                return Err(format!("{name} decoder accepted truncation at {length}").into());
            }
        }
        let mut with_trailing_byte = bytes.clone();
        with_trailing_byte.push(0);
        if codec::decode(&with_trailing_byte).is_ok() {
            return Err(format!("{name} decoder accepted trailing bytes").into());
        }
    }
    Ok(())
}

fn verify(seed: u64, operations: u64) -> Result<(), Box<dyn Error>> {
    verify_roundtrips()?;
    let mut rng = Rng::new(seed);
    let mut left = BitmapSet::new();
    let mut right = BitmapSet::new();
    let mut left_ref = BTreeSet::new();
    let mut right_ref = BTreeSet::new();

    for operation in 0..operations {
        let value = rng.value();
        let use_left = rng.next() & 1 == 0;
        let (bitmap, reference) = if use_left {
            (&mut left, &mut left_ref)
        } else {
            (&mut right, &mut right_ref)
        };
        match rng.next() % 100 {
            0..=39 => {
                if bitmap.insert(value) != reference.insert(value) {
                    return Err(format!("insert mismatch at operation {operation}").into());
                }
            }
            40..=74 => {
                if bitmap.remove(value) != reference.remove(&value) {
                    return Err(format!("remove mismatch at operation {operation}").into());
                }
            }
            _ => {
                if bitmap.contains(value) != reference.contains(&value) {
                    return Err(format!("membership mismatch at operation {operation}").into());
                }
            }
        }
        if operation % 4096 == 0 {
            check_set(&left, &left_ref, &mut rng).map_err(|error| format!("left: {error}"))?;
            check_set(&right, &right_ref, &mut rng).map_err(|error| format!("right: {error}"))?;
        }
    }

    check_set(&left, &left_ref, &mut rng).map_err(|error| format!("left: {error}"))?;
    check_set(&right, &right_ref, &mut rng).map_err(|error| format!("right: {error}"))?;
    let union = left_ref.union(&right_ref).copied().collect::<BTreeSet<_>>();
    let intersection = left_ref
        .intersection(&right_ref)
        .copied()
        .collect::<BTreeSet<_>>();
    let difference = left_ref
        .difference(&right_ref)
        .copied()
        .collect::<BTreeSet<_>>();
    check_set_operation(&left.union(&right), &union, "union", &mut rng)?;
    check_set_operation(
        &left.intersection(&right),
        &intersection,
        "intersection",
        &mut rng,
    )?;
    check_set_operation(
        &left.difference(&right),
        &difference,
        "difference",
        &mut rng,
    )?;
    if left.intersection_cardinality(&right) != intersection.len() as u64 {
        return Err("intersection-cardinality mismatch".into());
    }
    println!(
        "verified {operations} operations (seed {seed}); left={} right={}",
        left.cardinality(),
        right.cardinality()
    );
    Ok(())
}

fn parse_option(args: &[String], option: &str, default: u64) -> Result<u64, Box<dyn Error>> {
    match args.iter().position(|arg| arg == option) {
        Some(index) => Ok(args
            .get(index + 1)
            .ok_or_else(|| format!("missing value for {option}"))?
            .parse()?),
        None => Ok(default),
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        Some("verify") => verify(
            parse_option(&args, "--seed", 43)?,
            parse_option(&args, "--operations", 100_000)?,
        ),
        Some("bench") | Some("benchmark") => {
            benchmarks::run();
            Ok(())
        }
        _ => Err("usage: adaptive-bitmap-core verify [--seed N] [--operations N] | bench".into()),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
