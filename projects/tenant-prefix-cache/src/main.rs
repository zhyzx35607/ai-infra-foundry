use std::env;
use std::error::Error;
use std::time::Duration;

use tenant_prefix_cache::{CacheConfig, PrefixCache};

#[derive(Clone, Copy)]
struct Options {
    operations: usize,
    tenants: usize,
    capacity_tokens: usize,
    tenant_quota_tokens: usize,
    capacity_bytes: usize,
    tenant_quota_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            operations: 100_000,
            tenants: 8,
            capacity_tokens: 65_536,
            tenant_quota_tokens: 8_192,
            capacity_bytes: 16 * 1024 * 1024,
            tenant_quota_bytes: 4 * 1024 * 1024,
        }
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("tenant-prefix-cache: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let options = parse_options()?;
    let cache = PrefixCache::new(CacheConfig {
        capacity_tokens: options.capacity_tokens,
        per_tenant_quota_tokens: options.tenant_quota_tokens,
        capacity_bytes: options.capacity_bytes,
        per_tenant_quota_bytes: options.tenant_quota_bytes,
        protected_capacity: options.capacity_tokens / 4,
    })?;

    let mut reuse_depth_sum = 0_usize;
    let mut max_reuse_depth = 0_usize;
    let mut manual_isolation_findings = 0_u64;
    let mut isolation_probes = 0_u64;
    let mut latest_round = None;

    for operation in 0..options.operations {
        let tenant_number = operation % options.tenants;
        let tenant = format!("tenant-{tenant_number}");
        let round = operation / options.tenants;
        let sequence_id = round / 4;
        let tokens = request_tokens(sequence_id);
        let expected_state = state_bytes(tenant_number, sequence_id);
        let hit = cache.lookup(&tenant, &tokens);

        if round == 0 && tenant_number > 0 {
            isolation_probes += 1;
            if hit.is_some() {
                manual_isolation_findings += 1;
            }
        }

        if let Some(hit) = hit {
            reuse_depth_sum += hit.matched_tokens;
            max_reuse_depth = max_reuse_depth.max(hit.matched_tokens);
            if hit.matched_tokens == tokens.len() && hit.block.data() != expected_state {
                manual_isolation_findings += 1;
            }
            if hit.matched_tokens < tokens.len() {
                cache.insert(&tenant, &tokens, expected_state, None::<Duration>, false)?;
            }
        } else {
            cache.insert(&tenant, &tokens, expected_state, None::<Duration>, false)?;
        }

        latest_round = Some(round);
    }

    let stats = cache.stats();
    let completed_lookups = stats.hits + stats.misses;
    let hit_rate = if completed_lookups == 0 {
        0.0
    } else {
        stats.hits as f64 / completed_lookups as f64
    };
    let mean_reuse_depth = if stats.hits == 0 {
        0.0
    } else {
        reuse_depth_sum as f64 / stats.hits as f64
    };

    println!("operations={completed_lookups}");
    println!("tenants={}", options.tenants);
    println!(
        "workload_rounds={}",
        latest_round.map_or(0, |round| round + 1)
    );
    println!("hits={}", stats.hits);
    println!("misses={}", stats.misses);
    println!("hit_rate={hit_rate:.6}");
    println!("mean_reuse_depth={mean_reuse_depth:.3}");
    println!("max_reuse_depth={max_reuse_depth}");
    println!("resident_tokens={}", stats.resident_tokens);
    println!("shared_payload_bytes={}", stats.shared_payload_bytes);
    println!("private_payload_bytes={}", stats.private_payload_bytes);
    println!("evictions_ttl={}", stats.eviction_causes.ttl);
    println!(
        "evictions_tenant_quota={}",
        stats.eviction_causes.tenant_quota
    );
    println!("evictions_capacity={}", stats.eviction_causes.capacity);
    println!("isolation_probes={isolation_probes}");
    println!("cross_tenant_isolation_findings={manual_isolation_findings}");
    println!(
        "cache_isolation_violations={}",
        stats.tenant_isolation_violations
    );
    Ok(())
}

fn request_tokens(sequence_id: usize) -> Vec<u32> {
    let group = sequence_id / 8;
    let prefix = 10_000 + u32::try_from(group).unwrap_or(u32::MAX - 10_000);
    let mut tokens = vec![prefix, u32::try_from(group).unwrap_or(u32::MAX)];
    if !sequence_id.is_multiple_of(8) {
        tokens.push(30_000 + u32::try_from(sequence_id).unwrap_or(u32::MAX - 30_000));
        tokens.extend([7, 9]);
    }
    tokens
}

fn state_bytes(tenant_number: usize, sequence_id: usize) -> Vec<u8> {
    if sequence_id % 64 == 1 {
        b"shared-static-kv-page".to_vec()
    } else {
        format!("tenant-{tenant_number}/prefix-state-{sequence_id}").into_bytes()
    }
}

fn parse_options() -> Result<Options, Box<dyn Error>> {
    let mut options = Options::default();
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        if argument == "--help" || argument == "-h" {
            print_help();
            std::process::exit(0);
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {argument}"))?;
        match argument.as_str() {
            "--operations" => options.operations = parse_positive(&argument, &value)?,
            "--tenants" => options.tenants = parse_positive(&argument, &value)?,
            "--capacity-tokens" => options.capacity_tokens = parse_positive(&argument, &value)?,
            "--tenant-quota-tokens" => {
                options.tenant_quota_tokens = parse_positive(&argument, &value)?
            }
            "--capacity-bytes" => options.capacity_bytes = parse_positive(&argument, &value)?,
            "--tenant-quota-bytes" => {
                options.tenant_quota_bytes = parse_positive(&argument, &value)?
            }
            _ => return Err(format!("unknown option {argument}").into()),
        }
    }
    Ok(options)
}

fn parse_positive(name: &str, value: &str) -> Result<usize, Box<dyn Error>> {
    let parsed = value.parse::<usize>()?;
    if parsed == 0 {
        return Err(format!("{name} must be greater than zero").into());
    }
    Ok(parsed)
}

fn print_help() {
    println!(
        "Usage: tenant-prefix-cache [OPTIONS]\n\
         \n\
         Run a deterministic multi-tenant prefix-reuse workload.\n\
         \n\
         Options:\n\
           --operations N          Number of lookups to run (default 100000)\n\
           --tenants N             Tenant count (default 8)\n\
           --capacity-tokens N     Global resident-token limit (default 65536)\n\
           --tenant-quota-tokens N Per-tenant token limit (default 8192)\n\
           --capacity-bytes N      Global payload limit (default 16777216)\n\
           --tenant-quota-bytes N  Per-tenant payload limit (default 4194304)\n\
           -h, --help              Print this help"
    );
}
