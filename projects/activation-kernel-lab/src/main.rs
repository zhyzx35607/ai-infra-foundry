use activation_kernel_lab::{compare, fused, reference, Activation, Layout, Normalization, Pipeline, Tensor};
use clap::Parser;
use serde::Serialize;
use std::{error::Error, time::Instant};

#[derive(Parser)]
#[command(about = "Benchmark fused transformer activation pipelines on seeded CPU inputs")]
struct Args {
    #[arg(long, default_value_t=32)] rows: usize,
    #[arg(long, default_value_t=256)] cols: usize,
    #[arg(long, default_value_t=100)] iterations: usize,
    #[arg(long, default_value_t=42)] seed: u64,
    #[arg(long, value_enum, default_value="layer-norm")] norm: NormArg,
    #[arg(long, value_enum, default_value="gelu")] activation: ActivationArg,
    #[arg(long, value_enum, default_value="contiguous")] layout: LayoutArg,
    #[arg(long, default_value_t=1e-5)] epsilon: f32,
    #[arg(long, default_value_t=1e-4)] max_abs_error: f32,
}
#[derive(Clone, Copy, clap::ValueEnum)] enum NormArg { None, LayerNorm, RmsNorm }
#[derive(Clone, Copy, clap::ValueEnum)] enum ActivationArg { None, Gelu, Silu, Tanh }
#[derive(Clone, Copy, clap::ValueEnum)] enum LayoutArg { Contiguous, Strided }
#[derive(Serialize)] struct Report {
    schema_version: u32, seed: u64, rows: usize, cols: usize, output_shape: [usize;2], dtype: &'static str,
    layout: &'static str, normalization: Normalization, activation: Activation, iterations: usize,
    elapsed_seconds: f64, elements_per_second: f64, estimated_allocated_bytes_per_iteration: usize,
    error: activation_kernel_lab::ErrorStats, dispatch: activation_kernel_lab::Dispatch,
}
fn main() -> Result<(),Box<dyn Error>> {
    let a=Args::parse();
    if a.rows==0 || a.cols==0 || a.iterations==0 { return Err("rows, cols, and iterations must be positive".into()); }
    let norm=match a.norm { NormArg::None=>Normalization::None,NormArg::LayerNorm=>Normalization::LayerNorm,NormArg::RmsNorm=>Normalization::RmsNorm };
    let activation=match a.activation { ActivationArg::None=>Activation::None,ActivationArg::Gelu=>Activation::Gelu,ActivationArg::Silu=>Activation::Silu,ActivationArg::Tanh=>Activation::Tanh };
    let layout=match a.layout { LayoutArg::Contiguous=>Layout::Contiguous,LayoutArg::Strided=>Layout::Strided };
    let mut state=a.seed;
    let mut random=|| { state=state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (((state>>32) as u32) as f32 / u32::MAX as f32)*2.0-1.0 };
    let input=Tensor::new(a.rows,a.cols,(0..a.rows*a.cols).map(|_|random()).collect())?;
    let p=Pipeline{normalization:norm,activation,epsilon:a.epsilon,scale:vec![1.;a.cols],bias:vec![0.;a.cols]};
    let expected=reference(&input,&p)?;
    let (output,dispatch)=fused(&input,&p,layout)?;
    let error=compare(&expected,&output)?;
    if error.max_absolute>a.max_abs_error { return Err(format!("max absolute error {} exceeds configured bound {}",error.max_absolute,a.max_abs_error).into()); }
    let start=Instant::now();
    for _ in 0..a.iterations { std::hint::black_box(fused(std::hint::black_box(&input),&p,layout)?); }
    let elapsed=start.elapsed().as_secs_f64();
    let report=Report{schema_version:1,seed:a.seed,rows:a.rows,cols:a.cols,output_shape:[output.rows,output.cols],dtype:"f32",layout:layout.to_string().leak(),normalization:norm,activation,iterations:a.iterations,elapsed_seconds:elapsed,elements_per_second:(a.rows*a.cols*a.iterations) as f64/elapsed.max(f64::MIN_POSITIVE),estimated_allocated_bytes_per_iteration:a.rows*a.cols*4,error,dispatch};
    println!("{}",serde_json::to_string(&report)?); Ok(())
}
