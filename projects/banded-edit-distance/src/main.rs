use banded_edit_distance::{best_kernel, distance_within_kernel, Kernel};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let count = args
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(50_000usize);
    let mut seed = 0x343_u64;
    let mut pairs = Vec::with_capacity(count);
    for _ in 0..count {
        let mut a = vec![0; 32];
        let mut b = vec![0; 32];
        for x in a.iter_mut().chain(b.iter_mut()) {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *x = (seed >> 32) as u8;
        }
        // Inject close matches in half the pairs.
        if pairs.len() % 2 == 0 {
            b.copy_from_slice(&a);
            let index = seed as usize % b.len();
            b[index] ^= 1;
        }
        pairs.push((a, b));
    }
    let kernel = best_kernel();
    println!("seed=0x343 pairs={count} kernel={kernel:?}");
    for threshold in [2, 20] {
        let start = Instant::now();
        let scalar: Vec<_> = pairs
            .iter()
            .map(|(a, b)| distance_within_kernel(a, b, threshold, Kernel::Scalar).unwrap())
            .collect();
        let scalar_time = start.elapsed();
        let start = Instant::now();
        let optimized: Vec<_> = pairs
            .iter()
            .map(|(a, b)| distance_within_kernel(a, b, threshold, kernel).unwrap())
            .collect();
        let optimized_time = start.elapsed();
        assert_eq!(
            scalar, optimized,
            "optimized kernel mismatch at threshold {threshold}"
        );
        println!("threshold={threshold}: scalar {:.2} M pairs/s, optimized {:.2} M pairs/s; results match", count as f64 / scalar_time.as_secs_f64() / 1e6, count as f64 / optimized_time.as_secs_f64() / 1e6);
    }
    let boundary_a = vec![b'x'; 80];
    let mut boundary_b = boundary_a.clone();
    boundary_b[79] = b'y';
    for threshold in [0, 1, 2, 15, 16, 20, 80] {
        assert_eq!(
            distance_within_kernel(&boundary_a, &boundary_b, threshold, Kernel::Scalar).unwrap(),
            distance_within_kernel(&boundary_a, &boundary_b, threshold, kernel).unwrap()
        );
    }
    println!("boundary thresholds=0,1,2,15,16,20,80: scalar and optimized results match");
}
