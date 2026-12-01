use activation_kernel_lab::{compare, dispatch, fused, reference, Activation, Layout, Normalization, Pipeline, Tensor};
use clap::Parser;
use serde::Serialize;
use std::{error::Error, time::Instant};

#[derive(Parser)]
#[command(about = "Benchmark fused transformer activation pipelines on seeded CPU inputs")]
struct Args {
    #[arg(long, default_value_t = 32)] rows: usize,
    #[arg(long, default_value_t = 256)] cols: usize,
    #[arg(long, default_value_t = 100)] iterations: usize,
    #[arg(long, default_value_t = 42)] seed: u64,
    #[arg(long, value_enum, default_value = "layer-norm")] norm: NormArg,
    #[arg(long, value_enum, default_value = "gelu")] activation: ActivationArg,
    #[arg(long, value_enum, default_value = "contiguous")] layout: LayoutArg,
    #[arg(long, default_value_t = 1e-5)] epsilon: f32,
    #[arg(long, default_value_t = 1e-4)] max_abs_error: f32,
}
#[derive(Clone, Copy, clap::ValueEnum)] enum NormArg { None, LayerNorm, RmsNorm }
#[derive(Clone, Copy, clap::ValueEnum)] enum ActivationArg { None, Gelu, Silu, Tanh }
#[derive(Clone, Copy, clap::ValueEnum)] enum LayoutArg { Contiguous, Strided }

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    seed: u64,
    rows: usize,
    cols: usize,
    output_shape: [usize; 2],
    dtype: &'static str,
    layout: Layout,
    normalization: Normalization,
    activation: Activation,
    iterations: usize,
    elapsed_seconds: f64,
    elements_per_second: f64,
    estimated_allocated_bytes_per_iteration: usize,
    error: activation_kernel_lab::ErrorStats,
    dispatch: activation_kernel_lab::Dispatch,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();
    if args.rows == 0 || args.cols == 0 || args.iterations == 0 { return Err("rows, cols, and iterations must be positive".into()); }
    let element_count = args.rows.checked_mul(args.cols).ok_or("tensor dimensions overflow")?;
    let norm = match args.norm { NormArg::None => Normalization::None, NormArg::LayerNorm => Normalization::LayerNorm, NormArg::RmsNorm => Normalization::RmsNorm };
    let activation = match args.activation { ActivationArg::None => Activation::None, ActivationArg::Gelu => Activation::Gelu, ActivationArg::Silu => Activation::Silu, ActivationArg::Tanh => Activation::Tanh };
    let layout = match args.layout { LayoutArg::Contiguous => Layout::Contiguous, LayoutArg::Strided => Layout::Strided };
    let mut state = args.seed;
    let mut random = || { state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (((state >> 32) as u32) as f32 / u32::MAX as f32) * 2.0 - 1.0 };
    let input = Tensor::new(args.rows, args.cols, (0..element_count).map(|_| random()).collect())?;
    let pipeline = Pipeline { normalization: norm, activation, epsilon: args.epsilon, scale: vec![1.0; args.cols], bias: vec![0.0; args.cols] };
    let expected = reference(&input, &pipeline)?;
    let (output, selected) = fused(&input, &pipeline, layout)?;
    let error = compare(&expected, &output)?;
    if error.max_absolute > args.max_abs_error { return Err(format!("max absolute error {} exceeds configured bound {}", error.max_absolute, args.max_abs_error).into()); }
    // Output collection is retained only for one iteration; report its explicit bytes.
    let start = Instant::now();
    for _ in 0..args.iterations { std::hint::black_box(fused(std::hint::black_box(&input), &pipeline, layout)?); }
    let elapsed = start.elapsed().as_secs_f64();
    let report = Report {
        schema_version: 1, seed: args.seed, rows: args.rows, cols: args.cols, output_shape: [output.rows, output.cols], dtype: "f32", layout,
        normalization: norm, activation, iterations: args.iterations, elapsed_seconds: elapsed,
        elements_per_second: (element_count as f64 * args.iterations as f64) / elapsed.max(f64::MIN_POSITIVE),
        estimated_allocated_bytes_per_iteration: element_count.checked_mul(std::mem::size_of::<f32>()).ok_or("allocation size overflow")?,
        error, dispatch: selected,
    };
    // Validate dispatch reporting against the shape selected for execution.
    debug_assert_eq!(report.dispatch.kernel, dispatch(layout, args.cols).kernel);
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
