use incremental_token_stream::{BpeStream, ByteBpe, Token, Tokenizer};
use std::{env, error::Error, time::Instant};

const CHUNK_SIZES: [usize; 3] = [1, 7, 4096];
const SMOKE_SIZE: usize = 16 * 1024;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct TokenDigest {
    count: u64,
    hash: u64,
}

impl TokenDigest {
    fn push(&mut self, token: &Token) {
        self.count += 1;
        let mut value = token.id as u64;
        value = value.wrapping_mul(0x9e37_79b1_85eb_ca87) ^ token.start;
        value = value.wrapping_mul(0xc2b2_ae3d_27d4_eb4f) ^ token.end;
        self.hash = self
            .hash
            .rotate_left(13)
            .wrapping_add(value ^ 0x1656_67b1_9e37_79f9);
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("token-stream-bench: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut size = 1_000_000usize;
    let mut size_was_set = false;
    for argument in env::args().skip(1) {
        if argument == "--smoke" {
            if size_was_set {
                return Err("choose either --smoke or a byte count".into());
            }
            size = SMOKE_SIZE;
            size_was_set = true;
        } else if !size_was_set {
            size = argument.parse()?;
            size_was_set = true;
        } else {
            return Err("usage: token-stream-bench [--smoke | byte-count]".into());
        }
    }
    if size == 0 {
        return Err("byte count must be positive".into());
    }

    let data = make_input(size);
    let bpe = ByteBpe::new(&[
        (b'a' as u32, b'b' as u32, 0, 256),
        (256, b'c' as u32, 1, 257),
    ]);

    let start = Instant::now();
    let whole = bpe.encode(&data, 0);
    let whole_digest = digest_tokens(&whole);
    let whole_seconds = start.elapsed().as_secs_f64();
    println!(
        "mode=whole bytes={size} tokens={} seconds={whole_seconds:.6} throughput_mib_s={:.2} peak_buffered_bytes={size} digest={:016x}",
        whole_digest.count,
        throughput(size, whole_seconds),
        whole_digest.hash,
    );
    drop(whole);

    for chunk_size in CHUNK_SIZES {
        let start = Instant::now();
        let mut stream = BpeStream::new(bpe.clone(), size as u64);
        let mut streamed_digest = TokenDigest::default();
        for chunk in data.chunks(chunk_size) {
            for token in stream.feed(chunk)? {
                streamed_digest.push(&token);
            }
        }
        for token in stream.finalize()? {
            streamed_digest.push(&token);
        }
        let seconds = start.elapsed().as_secs_f64();
        let peak_buffered_bytes = stream.peak_buffered_bytes();
        let bound = chunk_size + 2 * bpe.max_token_bytes().saturating_sub(1);
        if streamed_digest != whole_digest {
            return Err(format!("stream output differs at chunk size {chunk_size}").into());
        }
        if peak_buffered_bytes > bound {
            return Err(format!(
                "buffer bound exceeded at chunk size {chunk_size}: {peak_buffered_bytes} > {bound}"
            )
            .into());
        }
        println!(
            "mode=stream chunk={chunk_size} bytes={size} tokens={} seconds={seconds:.6} throughput_mib_s={:.2} peak_buffered_bytes={peak_buffered_bytes} bound_bytes={bound} digest={:016x}",
            streamed_digest.count,
            throughput(size, seconds),
            streamed_digest.hash,
        );
    }
    Ok(())
}

fn make_input(size: usize) -> Vec<u8> {
    let mut data = vec![b'x'; size];
    let mut sites = [0, 5, 4095, size.saturating_sub(3)];
    sites.sort_unstable();
    let mut previous_end = 0;
    for start in sites {
        if start + 3 > size || start < previous_end {
            continue;
        }
        data[start..start + 3].copy_from_slice(b"abc");
        previous_end = start + 3;
    }
    data
}

fn digest_tokens(tokens: &[Token]) -> TokenDigest {
    let mut digest = TokenDigest::default();
    for token in tokens {
        digest.push(token);
    }
    digest
}

fn throughput(bytes: usize, seconds: f64) -> f64 {
    bytes as f64 / seconds.max(f64::MIN_POSITIVE) / (1024.0 * 1024.0)
}
