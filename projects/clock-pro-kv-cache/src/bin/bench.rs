use clock_pro_kv_cache::Cache;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};

#[derive(Serialize, Clone, PartialEq, Eq)]
struct Summary {
    workload: String,
    operations: usize,
    clock_hits: u64,
    lru_hits: u64,
    clock_evictions: u64,
    ghost_peak: usize,
    final_len: usize,
    reference_matches: bool,
}
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }
}
fn run(name: &str, operations: usize, mut key_at: impl FnMut(usize, &mut Rng) -> usize) -> Summary {
    let cap = 64;
    let ghost_limit = cap;
    let clock = Cache::new(4, cap, ghost_limit);
    let mut lru = HashMap::<usize, usize>::new();
    let mut order = VecDeque::new();
    let mut rng = Rng(157);
    let mut lru_hits = 0;
    let mut clock_hits = 0;
    let mut ghost_peak = 0;
    let mut reference_matches = true;
    for i in 0..operations {
        let key = key_at(i, &mut rng);
        if lru.contains_key(&key) {
            lru_hits += 1;
            order.retain(|k| *k != key);
            order.push_back(key);
        }
        if clock.get(&key).is_some() {
            clock_hits += 1;
        } else {
            if lru.len() == cap {
                if let Some(old) = order.pop_front() {
                    lru.remove(&old);
                }
            }
            lru.insert(key, key);
            order.push_back(key);
            if clock.put(key, key, 1) {
                reference_matches &= clock.get(&key) == Some(key);
            }
        }
        ghost_peak = ghost_peak.max(clock.ghost_count());
        reference_matches &= clock.ghost_count() <= clock.ghost_limit() && clock.used() <= cap;
    }
    let m = clock.metrics();
    Summary {
        workload: name.into(),
        operations,
        clock_hits,
        lru_hits,
        clock_evictions: m.evictions,
        ghost_peak,
        final_len: clock.len(),
        reference_matches,
    }
}
fn main() {
    let n = 20_000;
    let summaries = vec![
        run("scan", n, |i, _| i % 512),
        run("skewed", n, |_, r| ((r.next() % 1000) % 32) as usize),
        run("mixed", n, |i, r| {
            if i % 4 == 0 {
                (r.next() % 512) as usize
            } else {
                (r.next() % 96) as usize
            }
        }),
    ];
    for s in summaries {
        println!("{}", serde_json::to_string(&s).unwrap());
    }
}
