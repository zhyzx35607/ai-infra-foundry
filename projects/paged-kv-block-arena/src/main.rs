use paged_kv_block_arena::{Arena, ArenaError, SequenceId};
use std::collections::HashMap;
use std::env;
use std::process::ExitCode;
use std::time::Instant;

const BLOCK_TOKENS: usize = 8;
const STATE_WIDTH: usize = 4;

#[derive(Clone, Copy, Debug)]
struct Config {
    seed: u64,
    operations: usize,
    blocks: usize,
}

#[derive(Clone, Debug)]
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

    fn below(&mut self, upper: usize) -> usize {
        (self.next() as usize) % upper
    }

    fn token(&mut self) -> [f32; STATE_WIDTH] {
        let mut state = [0.0; STATE_WIDTH];
        for value in &mut state {
            *value = (self.next() & 0x00ff_ffff) as f32;
        }
        state
    }
}

type Oracle = HashMap<SequenceId, Vec<[f32; STATE_WIDTH]>>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "help".to_owned());
    if command == "help" || command == "--help" || command == "-h" {
        print_help();
        return Ok(());
    }
    if command != "verify" && command != "benchmark" {
        return Err(format!(
            "unknown command {command:?}; use verify or benchmark"
        ));
    }
    let config = parse_config(args)?;
    if config.blocks < 8 {
        return Err("--blocks must be at least 8 for the reclamation workload".into());
    }
    match command.as_str() {
        "verify" => verify(config),
        "benchmark" => benchmark(config),
        _ => unreachable!(),
    }
}

fn print_help() {
    println!(
        "paged-kv-block-arena <verify|benchmark> [--seed N] [--operations N] [--blocks N]\n\n\
         verify compares each operation against a dense sequence oracle.\n\
         benchmark runs prefix sharing, divergence, exhaustion recovery, and reclamation.\n\
         Defaults: --seed 41 --operations 100000 --blocks 256."
    );
}

fn parse_config(args: impl Iterator<Item = String>) -> Result<Config, String> {
    let mut config = Config {
        seed: 41,
        operations: 100_000,
        blocks: 256,
    };
    let mut args = args;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--seed" => config.seed = value.parse().map_err(|_| "invalid --seed".to_owned())?,
            "--operations" => {
                config.operations = value
                    .parse()
                    .map_err(|_| "invalid --operations".to_owned())?
            }
            "--blocks" => {
                config.blocks = value.parse().map_err(|_| "invalid --blocks".to_owned())?
            }
            _ => return Err(format!("unknown option {flag:?}")),
        }
    }
    if config.operations == 0 {
        return Err("--operations must be nonzero".into());
    }
    Ok(config)
}

fn verify(config: Config) -> Result<(), String> {
    let started = Instant::now();
    let mut arena = Arena::new(config.blocks, BLOCK_TOKENS, STATE_WIDTH).map_err(show)?;
    let mut oracle = Oracle::new();
    let mut rng = Rng::new(config.seed);

    deterministic_scenarios(&mut arena, &mut oracle, &mut rng).map_err(show)?;
    compare_all(&arena, &oracle).map_err(show)?;

    let mut live: Vec<SequenceId> = oracle.keys().copied().collect();
    live.sort_unstable_by_key(|id| id.get());
    for operation in 0..config.operations {
        if live.is_empty() {
            let id = arena.create_sequence().map_err(show)?;
            oracle.insert(id, Vec::new());
            live.push(id);
        }
        let choice = rng.below(100);
        let sequence = live[rng.below(live.len())];
        match choice {
            0..=35 => {
                let count = 1 + rng.below(BLOCK_TOKENS * 2 + 1);
                let mut tokens = Vec::with_capacity(count);
                let mut flat = Vec::with_capacity(count * STATE_WIDTH);
                for _ in 0..count {
                    let token = rng.token();
                    flat.extend_from_slice(&token);
                    tokens.push(token);
                }
                match arena.append(sequence, &flat) {
                    Ok(()) => oracle
                        .get_mut(&sequence)
                        .expect("known sequence")
                        .extend(tokens),
                    Err(ArenaError::NoSpace { .. }) => {}
                    Err(error) => return Err(show(error)),
                }
            }
            36..=51 if live.len() < 20 => {
                let fork = arena.fork(sequence).map_err(show)?;
                oracle.insert(fork, oracle.get(&sequence).expect("known sequence").clone());
                live.push(fork);
            }
            36..=67 => {
                let length = oracle.get(&sequence).expect("known sequence").len();
                let new_length = rng.below(length + 1);
                arena.truncate(sequence, new_length).map_err(show)?;
                oracle
                    .get_mut(&sequence)
                    .expect("known sequence")
                    .truncate(new_length);
            }
            68..=83 => {
                let length = oracle.get(&sequence).expect("known sequence").len();
                if length != 0 {
                    let position = rng.below(length);
                    let token = rng.token();
                    match arena.write_token(sequence, position, &token) {
                        Ok(()) => {
                            oracle.get_mut(&sequence).expect("known sequence")[position] = token
                        }
                        Err(ArenaError::NoSpace { .. }) => {}
                        Err(error) => return Err(show(error)),
                    }
                }
            }
            84..=92 if live.len() > 1 => {
                arena.release(sequence).map_err(show)?;
                oracle.remove(&sequence);
                live.retain(|id| *id != sequence);
            }
            _ if live.len() < 20 => {
                let id = arena.create_sequence().map_err(show)?;
                oracle.insert(id, Vec::new());
                live.push(id);
            }
            _ => {
                let length = oracle.get(&sequence).expect("known sequence").len();
                let new_length = rng.below(length + 1);
                arena.truncate(sequence, new_length).map_err(show)?;
                oracle
                    .get_mut(&sequence)
                    .expect("known sequence")
                    .truncate(new_length);
            }
        }
        arena.check_invariants().map_err(show)?;
        compare_all(&arena, &oracle).map_err(show)?;
        if operation % 20_000 == 0 && operation != 0 {
            eprintln!("verified {operation} operations");
        }
    }

    let workload_stats = arena.stats();
    for id in live {
        arena.release(id).map_err(show)?;
        oracle.remove(&id);
    }
    arena.check_invariants().map_err(show)?;
    if !oracle.is_empty() || arena.stats().live_blocks != 0 {
        return Err("teardown leaked sequence state or blocks".into());
    }
    let stats = arena.stats();
    println!(
        "verify ok: seed={} operations={} copied_bytes={} live_blocks={} peak_occupancy={} teardown_live_blocks={} elapsed_ms={:.2}",
        config.seed,
        config.operations,
        stats.copied_bytes,
        workload_stats.live_blocks,
        stats.peak_live_blocks,
        stats.live_blocks,
        started.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn deterministic_scenarios(
    arena: &mut Arena,
    oracle: &mut Oracle,
    rng: &mut Rng,
) -> Result<(), ArenaError> {
    let prefix = arena.create_sequence()?;
    oracle.insert(prefix, Vec::new());
    let prefix_data = random_tokens(rng, 3);
    arena.append(prefix, &flatten(&prefix_data))?;
    oracle
        .get_mut(&prefix)
        .expect("inserted")
        .extend(prefix_data);
    compare_all(arena, oracle)?;

    let diverged = arena.fork(prefix)?;
    oracle.insert(diverged, oracle.get(&prefix).expect("inserted").clone());
    compare_all(arena, oracle)?;
    let branch_data = random_tokens(rng, 14);
    arena.append(diverged, &flatten(&branch_data))?;
    oracle
        .get_mut(&diverged)
        .expect("inserted")
        .extend(branch_data);
    compare_all(arena, oracle)?;

    let sibling = arena.fork(prefix)?;
    oracle.insert(sibling, oracle.get(&prefix).expect("inserted").clone());
    let target = arena.fork(sibling)?;
    oracle.insert(target, oracle.get(&sibling).expect("inserted").clone());
    compare_all(arena, oracle)?;

    let mut pressure = Vec::new();
    while arena.stats().free_blocks != 0 {
        let id = arena.create_sequence()?;
        oracle.insert(id, Vec::new());
        let fill = random_tokens(rng, BLOCK_TOKENS);
        arena.append(id, &flatten(&fill))?;
        oracle.get_mut(&id).expect("inserted").extend(fill);
        pressure.push(id);
    }
    compare_all(arena, oracle)?;
    let failed_batch = random_tokens(rng, BLOCK_TOKENS * 2);
    match arena.append(target, &flatten(&failed_batch)) {
        Err(ArenaError::NoSpace { .. }) => {}
        Err(error) => return Err(error),
        Ok(()) => {
            return Err(ArenaError::InvariantViolation(
                "full arena unexpectedly accepted reservation".into(),
            ))
        }
    }
    compare_all(arena, oracle)?;
    for id in pressure {
        arena.release(id)?;
        oracle.remove(&id);
    }
    compare_all(arena, oracle)?;
    arena.append(target, &flatten(&failed_batch))?;
    oracle
        .get_mut(&target)
        .expect("inserted")
        .extend(failed_batch);
    compare_all(arena, oracle)?;

    arena.release(diverged)?;
    oracle.remove(&diverged);
    compare_all(arena, oracle)?;

    let shared_truncate = arena.len(sibling)?;
    arena.truncate(sibling, 1)?;
    oracle.get_mut(&sibling).expect("inserted").truncate(1);
    compare_all(arena, oracle)?;
    let after_truncate = random_tokens(rng, BLOCK_TOKENS + 1);
    arena.append(sibling, &flatten(&after_truncate))?;
    oracle
        .get_mut(&sibling)
        .expect("inserted")
        .extend(after_truncate);
    compare_all(arena, oracle)?;
    if shared_truncate <= 1 {
        return Err(ArenaError::InvariantViolation(
            "truncate scenario did not start with a shared prefix".into(),
        ));
    }

    let stale_sequence = arena.create_sequence()?;
    oracle.insert(stale_sequence, Vec::new());
    let stale_data = random_tokens(rng, 1);
    arena.append(stale_sequence, &flatten(&stale_data))?;
    oracle
        .get_mut(&stale_sequence)
        .expect("inserted")
        .extend(stale_data);
    let stale_handle = arena.block_handle(stale_sequence, 0)?;
    compare_all(arena, oracle)?;
    arena.release(stale_sequence)?;
    oracle.remove(&stale_sequence);
    let replacement = arena.create_sequence()?;
    oracle.insert(replacement, Vec::new());
    let replacement_data = random_tokens(rng, 1);
    arena.append(replacement, &flatten(&replacement_data))?;
    oracle
        .get_mut(&replacement)
        .expect("inserted")
        .extend(replacement_data);
    if arena.validate_handle(stale_handle).is_ok() {
        return Err(ArenaError::InvariantViolation(
            "released block handle remained valid after reuse".into(),
        ));
    }
    compare_all(arena, oracle)?;
    arena.release(replacement)?;
    oracle.remove(&replacement);
    compare_all(arena, oracle)?;
    Ok(())
}

fn benchmark(config: Config) -> Result<(), String> {
    let started = Instant::now();
    let mut arena = Arena::new(config.blocks, 32, 16).map_err(show)?;
    let mut rng = Rng::new(config.seed);
    let prefix = arena.create_sequence().map_err(show)?;
    let shared_prefix = random_tokens_width::<16>(&mut rng, 16);
    arena
        .append(prefix, &flatten_width(&shared_prefix))
        .map_err(show)?;
    let fanout = (config.blocks / 3).clamp(1, 16);
    let mut branches = Vec::new();
    for _ in 0..fanout {
        let branch = arena.fork(prefix).map_err(show)?;
        let divergence = random_tokens_width::<16>(&mut rng, 1);
        arena
            .append(branch, &flatten_width(&divergence))
            .map_err(show)?;
        branches.push(branch);
    }

    let recovery_target = arena.fork(prefix).map_err(show)?;
    let reservation = random_tokens_width::<16>(&mut rng, 65);
    let mut pressure = Vec::new();
    while arena.stats().free_blocks != 0 {
        let id = arena.create_sequence().map_err(show)?;
        let fill = random_tokens_width::<16>(&mut rng, 32);
        arena.append(id, &flatten_width(&fill)).map_err(show)?;
        pressure.push(id);
    }
    if !matches!(
        arena.append(recovery_target, &flatten_width(&reservation)),
        Err(ArenaError::NoSpace { .. })
    ) {
        return Err("benchmark exhaustion phase did not fail as expected".into());
    }
    for id in pressure {
        arena.release(id).map_err(show)?;
    }
    arena
        .append(recovery_target, &flatten_width(&reservation))
        .map_err(show)?;

    for branch in branches {
        arena.truncate(branch, 8).map_err(show)?;
        let tail = random_tokens_width::<16>(&mut rng, 1);
        arena.append(branch, &flatten_width(&tail)).map_err(show)?;
        arena.release(branch).map_err(show)?;
    }

    let mut recovery_count = 1usize;
    for operation in 0..config.operations {
        if operation % 5 < 3 {
            let count = 1 + rng.below(16);
            let batch = random_tokens_width::<16>(&mut rng, count);
            match arena.append(recovery_target, &flatten_width(&batch)) {
                Ok(()) => {}
                Err(ArenaError::NoSpace { .. }) => {
                    recovery_count += 1;
                    let length = arena.len(recovery_target).map_err(show)?;
                    let keep = length.saturating_sub(32 * 3);
                    arena.truncate(recovery_target, keep).map_err(show)?;
                    arena
                        .append(recovery_target, &flatten_width(&batch))
                        .map_err(show)?;
                }
                Err(error) => return Err(show(error)),
            }
        } else if operation % 5 == 3 {
            let length = arena.len(recovery_target).map_err(show)?;
            if length != 0 {
                let position = rng.below(length);
                let state = random_tokens_width::<16>(&mut rng, 1).pop().unwrap();
                arena
                    .write_token(recovery_target, position, &state)
                    .map_err(show)?;
            }
        } else {
            let length = arena.len(recovery_target).map_err(show)?;
            if length != 0 {
                let remove = rng.below(65);
                arena
                    .truncate(recovery_target, length.saturating_sub(remove))
                    .map_err(show)?;
            }
        }
        if operation % 1024 == 0 {
            arena.check_invariants().map_err(show)?;
        }
    }
    let active_stats = arena.stats();
    arena.check_invariants().map_err(show)?;
    for sequence in [prefix, recovery_target] {
        arena.release(sequence).map_err(show)?;
    }
    arena.check_invariants().map_err(show)?;
    let final_stats = arena.stats();
    if final_stats.live_blocks != 0 {
        return Err("benchmark teardown leaked blocks".into());
    }
    println!(
        "benchmark ok: seed={} operations={} recovery_events={} phases=prefix-sharing,fork-divergence,exhaustion-recovery,reclamation copied_bytes={} live_blocks_before_teardown={} peak_occupancy={} teardown_live_blocks={} elapsed_ms={:.2}",
        config.seed,
        config.operations,
        recovery_count,
        final_stats.copied_bytes,
        active_stats.live_blocks,
        final_stats.peak_live_blocks,
        final_stats.live_blocks,
        started.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn compare_all(arena: &Arena, oracle: &Oracle) -> Result<(), ArenaError> {
    if arena.stats().sequence_count != oracle.len() {
        return Err(ArenaError::InvariantViolation(
            "sequence count differs from dense oracle".into(),
        ));
    }
    let mut observed = [0.0; STATE_WIDTH];
    for (id, expected) in oracle {
        if arena.len(*id)? != expected.len() {
            return Err(ArenaError::InvariantViolation(format!(
                "sequence {} length differs from dense oracle",
                id.get()
            )));
        }
        for (position, token) in expected.iter().enumerate() {
            arena.read_token_into(*id, position, &mut observed)?;
            if &observed != token {
                return Err(ArenaError::InvariantViolation(format!(
                    "sequence {} token {position} differs from dense oracle",
                    id.get()
                )));
            }
        }
    }
    Ok(())
}

fn random_tokens(rng: &mut Rng, count: usize) -> Vec<[f32; STATE_WIDTH]> {
    (0..count).map(|_| rng.token()).collect()
}

fn random_tokens_width<const WIDTH: usize>(rng: &mut Rng, count: usize) -> Vec<[f32; WIDTH]> {
    (0..count)
        .map(|_| {
            let mut token = [0.0; WIDTH];
            for value in &mut token {
                *value = (rng.next() & 0x00ff_ffff) as f32;
            }
            token
        })
        .collect()
}

fn flatten(tokens: &[[f32; STATE_WIDTH]]) -> Vec<f32> {
    tokens
        .iter()
        .flat_map(|token| token.iter().copied())
        .collect()
}

fn flatten_width<const WIDTH: usize>(tokens: &[[f32; WIDTH]]) -> Vec<f32> {
    tokens
        .iter()
        .flat_map(|token| token.iter().copied())
        .collect()
}

fn show(error: ArenaError) -> String {
    error.to_string()
}
