use embedding_drift_monitor::{compare, ingest, Policy, Summary};
use std::io::Cursor;
fn sample(kind: &str, n: usize) -> Summary {
    let mut s = Summary::with_sketch(2, 32, 8, 304).unwrap();
    let mut x = 7u64;
    for i in 0..n {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
        let u = ((x >> 11) as f64) / (u64::MAX >> 11) as f64;
        let (a, b) = match kind {
            "mean" => (u * 0.2 + 1.0, u * 0.2),
            "variance" => ((u - 0.5) * 2.0, (u - 0.5) * 2.0),
            _ => ((u - 0.5) * 0.2, (u - 0.5) * 0.2),
        };
        s.add(&[a, b], n as u64).unwrap();
        let _ = i;
    }
    s
}
#[test]
fn detects_mean_and_variance_shift_and_keeps_null_stable() {
    let r = sample("base", 2000);
    let p = Policy {
        min_samples: 50,
        standardized_shift: 3.0,
        histogram_cdf: 0.2,
        variance_ratio: 2.0,
        projection_shift: 3.0,
    };
    let stable = compare(&r, &sample("base", 2000), &p).unwrap();
    assert_eq!(stable.status, "stable");
    assert_eq!(
        serde_json::to_string(&stable).unwrap(),
        serde_json::to_string(&compare(&r, &sample("base", 2000), &p).unwrap()).unwrap()
    );
    let mean = compare(&r, &sample("mean", 2000), &p).unwrap();
    assert_eq!(mean.status, "drift_detected");
    assert!(!mean.affected_dimensions.is_empty());
    let var = compare(&r, &sample("variance", 2000), &p).unwrap();
    assert_eq!(var.status, "drift_detected");
    assert!(var.max_variance_ratio >= p.variance_ratio || var.max_histogram_cdf >= p.histogram_cdf);
}
#[test]
fn validates_bounds_dimensions_schema_and_jsonl() {
    let mut s = Summary::new(2, 8).unwrap();
    let limit = s.retained_bytes();
    for _ in 0..20 {
        s.add(&[0.0, 1.0], 20).unwrap()
    }
    assert_eq!(s.retained_bytes(), limit);
    assert!(s.add(&[0.0, 1.0], 20).is_err());
    assert!(s.add(&[1.0], 30).is_err());
    let mut other = Summary::new(3, 8).unwrap();
    other.add(&[0.0, 1.0, 2.0], 1).unwrap();
    assert!(compare(&s, &other, &Policy::default()).is_err());
    let mut old = s.clone();
    old.schema_version = 99;
    assert!(compare(&old, &s, &Policy::default()).is_err());
    assert!(ingest(Cursor::new("[1,\"bad\"]\n"), &mut s, 30, 100).is_err());
}
