use int8_matmul_lab::{
    matmul_blocked, matmul_f64_reference, profile_error_f64, quantize_per_row, quantize_per_tensor,
    Matrix,
};
use std::time::Instant;

fn usage() -> ! {
    eprintln!("usage: int8-matmul-lab [--m M] [--k K] [--n N] [--seed S] [--block B]");
    std::process::exit(2);
}
fn arg(args: &[String], key: &str, default: usize) -> usize {
    args.iter()
        .position(|x| x == key)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|x| x == "--help" || x == "-h") {
        usage();
    }
    let m = arg(&args, "--m", 128);
    let k = arg(&args, "--k", 128);
    let n = arg(&args, "--n", 128);
    let block = arg(&args, "--block", 32);
    let seed = arg(&args, "--seed", 1) as u64;
    let repeats = arg(&args, "--repeat", 1).max(1);
    if block == 0 || m.checked_mul(k).is_none() || k.checked_mul(n).is_none() {
        usage();
    }
    let mut state = seed;
    let mut gen = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (((state >> 33) as i32 as f32) / i32::MAX as f32) * 2.0
    };
    let av: Vec<f32> = (0..m * k).map(|_| gen()).collect();
    let bv: Vec<f32> = (0..k * n).map(|_| gen()).collect();
    let checksum = av
        .iter()
        .chain(&bv)
        .fold(0xcbf29ce484222325_u64, |hash, value| {
            (hash ^ u64::from(value.to_bits())).wrapping_mul(0x100000001b3)
        });
    let a = quantize_per_row(&av, m, k)?;
    let b = quantize_per_tensor(&bv, k, n)?;
    let af = Matrix::new(m, k, av)?;
    let bf = Matrix::new(k, n, bv)?;
    let reference = matmul_f64_reference(&af, &bf)?;
    let start = Instant::now();
    let mut actual = matmul_blocked(&a, &b, block)?;
    for _ in 1..repeats {
        actual = matmul_blocked(&a, &b, block)?;
    }
    let elapsed = start.elapsed().as_secs_f64() / repeats as f64;
    let err = profile_error_f64(&actual, &reference)?;
    let ops = 2.0 * m as f64 * k as f64 * n as f64;
    println!("{{\"m\":{m},\"k\":{k},\"n\":{n},\"seed\":{seed},\"block\":{block},\"kernel\":\"blocked_quantized\",\"repeat\":{repeats},\"input_checksum\":\"{checksum:016x}\",\"elapsed_seconds\":{elapsed:.9},\"throughput_gops\":{},\"max_absolute_error\":{},\"mean_absolute_error\":{},\"mean_squared_error\":{},\"max_relative_error\":{},\"mean_relative_error\":{}}}", ops/elapsed/1e9, err.max_absolute_error, err.mean_absolute_error, err.mean_squared_error, err.max_relative_error, err.mean_relative_error);
    Ok(())
}
