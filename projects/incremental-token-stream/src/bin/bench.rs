use incremental_token_stream::{BpeStream, ByteBpe, Tokenizer};
use std::time::Instant;
fn main() {
    let size = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1_000_000);
    let data: Vec<u8> = (0..size).map(|i| b'a' + (i % 26) as u8).collect();
    let bpe = ByteBpe::empty();
    let start = Instant::now();
    let whole = bpe.encode(&data, 0);
    let whole_secs = start.elapsed().as_secs_f64();
    println!("mode=whole bytes={size} tokens={} seconds={whole_secs:.6} throughput_mib_s={:.2} peak_buffered_bytes={size}",whole.len(),size as f64/whole_secs/1048576.0);
    for chunk in [1, 7, 4096] {
        let start = Instant::now();
        let mut stream = BpeStream::new(bpe.clone(), size as u64);
        let mut n = 0;
        for c in data.chunks(chunk) {
            n += stream.feed(c).unwrap().len()
        }
        n += stream.finalize().unwrap().len();
        let secs = start.elapsed().as_secs_f64();
        println!("mode=stream chunk={chunk} bytes={size} tokens={n} seconds={secs:.6} throughput_mib_s={:.2} peak_buffered_bytes={}",size as f64/secs/1048576.0,stream.peak_buffered_bytes());
        assert_eq!(n, whole.len());
    }
}
