use quant_calibration_engine::{calibrate, Config, Method, Quantization};
fn main() {
    for distribution in ["uniform", "normal", "outlier"] {
        for method in [Method::MinMax, Method::Percentile, Method::Histogram] {
            for bits in [4, 8, 16] {
                let mut state = 0x9e3779b97f4a7c15u64;
                let mut next = || {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state as f64) / (u64::MAX as f64)
                };
                let data = (0..20_000)
                    .map(|i| {
                        let u = next().clamp(1e-12, 1.0 - 1e-12);
                        let v = next();
                        match distribution {
                            "uniform" => 2.0 * u - 1.0,
                            "outlier" if i % 100 == 0 => (2.0 * u - 1.0) * 12.0,
                            _ => (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos(),
                        }
                    })
                    .collect::<Vec<_>>();
                let config = Config {
                    method,
                    quantization: Quantization::Asymmetric,
                    bits,
                    percentile: 99.9,
                    bins: 512,
                    max_samples: 20_000,
                };
                let row = calibrate(data, &config).unwrap();
                println!("{}", serde_json::to_string(&row).unwrap());
            }
        }
    }
}
