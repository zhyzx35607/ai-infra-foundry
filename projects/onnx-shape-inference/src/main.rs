fn main() -> Result<(), Box<dyn std::error::Error>> {
    onnx_shape_inference::cli::run_cli(std::env::args().skip(1))
}
