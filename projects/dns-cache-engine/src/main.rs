use dns_cache_engine::{decode, CacheKey, Limits, TtlCache};
use serde_json::json;
use std::io::{self, Read};

fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let compact: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':')
        .collect();
    if !compact.len().is_multiple_of(2) {
        return Err("hex input must contain complete bytes".into());
    }
    (0..compact.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&compact[i..i + 2], 16)
                .map_err(|_| "invalid hexadecimal input".to_string())
        })
        .collect()
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut hex = args.next().unwrap_or_default();
    if hex.is_empty() {
        io::stdin()
            .read_to_string(&mut hex)
            .map_err(|e| e.to_string())?;
    }
    let bytes = parse_hex(hex.trim())?;
    let message = decode(&bytes, Limits::default()).map_err(|e| format!("decode error: {e:?}"))?;
    let mut cache = TtlCache::default();
    let mut operations = Vec::new();
    if message.response {
        for q in &message.questions {
            let matching: Vec<_> = message
                .answers
                .iter()
                .filter(|r| {
                    r.name.eq_ignore_ascii_case(&q.name)
                        && (r.rr_type == q.qtype || q.qtype == 255)
                        && r.class == q.qclass
                })
                .cloned()
                .collect();
            let negative = message.rcode == 3 || matching.is_empty();
            let key = CacheKey::new(&q.name, q.qtype, q.qclass);
            let inserted = cache.insert(key.clone(), matching, negative, 0, 30);
            operations.push(json!({"operation":"insert","key":key,"negative":negative,"inserted":inserted,"lookup":cache.lookup(&key,0)}));
        }
    }
    println!(
        "{}",
        serde_json::to_string(&json!({"message":message,"cache_operations":operations}))
            .map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2);
    }
}
