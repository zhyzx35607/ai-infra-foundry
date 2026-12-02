use embedding_drift_monitor::{compare, ingest, Policy, Summary};
use std::io::Cursor;
fn seeded(seed: u64, shift: f64, n: usize) -> Summary {
    let mut x = seed;
    let mut s = Summary::new(2, 32).unwrap();
    for _ in 0..n {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
        let u = ((x >> 11) as f64) / (u64::MAX >> 11) as f64;
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
        let w = ((x >> 11) as f64) / (u64::MAX >> 11) as f64;
        let v = [(u - 0.5) * 0.2 + shift, (w - 0.5) * 0.2];
        s.add(&v, n as u64).unwrap()
    }
    s
}
#[test]
fn stable_shifted_and_evidence_policy() {
    let base = seeded(8, 0.0, 1000);
    let stable = seeded(9, 0.0, 1000);
    let shifted = seeded(9, 1.0, 1000);
    let p = Policy {
        min_samples: 50,
        standardized_shift: 3.0,
        norm_cdf: 0.2,
    };
    assert_eq!(compare(&base, &stable, &p).unwrap().status, "stable");
    assert_eq!(
        compare(&base, &shifted, &p).unwrap().status,
        "drift_detected"
    );
    assert_eq!(
        compare(&base, &seeded(1, 0.0, 4), &p).unwrap().status,
        "insufficient_evidence"
    );
}
#[test]
fn bounded_limit_validation_and_determinism() {
    let mut s = Summary::new(2, 8).unwrap();
    assert!(s.add(&[1.0], 10).is_err());
    assert!(s.add(&[f64::NAN, 0.0], 10).is_err());
    for _ in 0..10 {
        s.add(&[0.0, 1.0], 10).unwrap()
    }
    assert!(s.add(&[0.0, 1.0], 10).is_err());
    assert_eq!(s.dimensions.len(), 2);
    assert_eq!(s.norm_histogram.counts.len(), 8);
    let a = seeded(21, 0.3, 100);
    let b = seeded(21, 0.3, 100);
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
}
#[test]
fn jsonl_rejects_bad_vectors() {
    let mut s = Summary::new(2, 8).unwrap();
    assert!(ingest(Cursor::new("[1,\"bad\"]\n"), &mut s, 10, 100).is_err());
    assert!(ingest(Cursor::new("[1,2,3]\n"), &mut s, 10, 100).is_err());
}
