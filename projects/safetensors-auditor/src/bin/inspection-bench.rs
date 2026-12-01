use safetensors_auditor::{inspect, Limits};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::PathBuf,
    time::Instant,
};

fn main() {
    let path = env::args_os().nth(1).map(PathBuf::from);
    let generated_path = PathBuf::from("target/inspection-bench.safetensors");
    let path = path.unwrap_or_else(|| {
        fs::create_dir_all("target").expect("create target directory");
        let payload_bytes = 1024 * 1024 * 1024u64;
        let header = format!(
            r#"{{"large":{{"dtype":"U8","shape":[{}],"data_offsets":[0,{}]}}}}"#,
            payload_bytes, payload_bytes
        );
        let mut file = File::create(&generated_path).expect("create sparse benchmark file");
        file.write_all(&(header.len() as u64).to_le_bytes())
            .expect("write header length");
        file.write_all(header.as_bytes()).expect("write header");
        file.set_len(8 + header.len() as u64 + payload_bytes)
            .expect("set sparse payload length");
        generated_path
    });
    let start = Instant::now();
    let report = inspect(File::open(&path).expect("open fixture"), &Limits::default())
        .expect("inspect fixture");
    println!(
        "file_bytes={} header_bytes={} payload_bytes={} tensor_count={} elapsed_us={} payload_resident_bytes=0",
        report.file_size,
        report.header_bytes,
        report.file_size - 8 - report.header_bytes,
        report.tensors.len(),
        start.elapsed().as_micros()
    );
}
