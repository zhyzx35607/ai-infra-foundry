use std::{
    fs::{self, File},
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use clap::{Parser, Subcommand};
use seekable_zstd_container::{
    open_bytes, open_file, pack_file_atomic, publish_atomic, write_container, ReaderOptions,
    SeekableReader, WriterOptions,
};

static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Parser)]
#[command(
    name = "seekable-zstd",
    about = "Pack and query independent Zstandard frames"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Pack {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long, default_value_t = 1024 * 1024)]
        frame_size: usize,
        #[arg(long, default_value_t = 3)]
        level: i32,
        #[arg(long)]
        checksums: bool,
    },
    Unpack {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    Slice {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        offset: u64,
        #[arg(long)]
        length: usize,
        #[arg(long)]
        output: PathBuf,
    },
    Verify {
        #[arg(long, default_value_t = 1712)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        cases: usize,
        #[arg(long)]
        exercise_corrupt_index: bool,
        #[arg(long)]
        assert_range_equivalence: bool,
    },
    Benchmark {
        #[arg(long, default_value_t = 64)]
        input_mib: u64,
        #[arg(long, default_value_t = 1000)]
        queries: usize,
        #[arg(long, default_value_t = 4096)]
        range_bytes: usize,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Pack {
            input,
            output,
            frame_size,
            level,
            checksums,
        } => {
            let stats = pack_file_atomic(
                &input,
                &output,
                &WriterOptions {
                    frame_size,
                    compression_level: level,
                    checksums,
                    ..WriterOptions::default()
                },
            )?;
            println!(
                "packed {} bytes into {} bytes across {} frames",
                stats.input_bytes, stats.container_bytes, stats.frame_count
            );
        }
        Command::Unpack { input, output } => {
            let mut reader = open_file(&input, ReaderOptions::default())?;
            let size = reader.index().total_decompressed_size;
            let stats = publish_atomic(&output, |file| copy_unpacked(&mut reader, size, file))?;
            print_read_stats("unpacked", size, stats);
        }
        Command::Slice {
            input,
            offset,
            length,
            output,
        } => {
            let mut reader = open_file(&input, ReaderOptions::default())?;
            let bytes = reader.read_range(offset, length)?;
            let stats = reader.stats();
            publish_atomic(&output, |file| file.write_all(&bytes))?;
            print_read_stats("sliced", bytes.len() as u64, stats);
        }
        Command::Verify {
            seed,
            cases,
            exercise_corrupt_index,
            assert_range_equivalence,
        } => verify(
            seed,
            cases,
            exercise_corrupt_index,
            assert_range_equivalence,
        )?,
        Command::Benchmark {
            input_mib,
            queries,
            range_bytes,
        } => benchmark(input_mib, queries, range_bytes)?,
    }
    Ok(())
}

fn copy_unpacked<R: io::Read + io::Seek>(
    reader: &mut SeekableReader<R>,
    total_size: u64,
    output: &mut File,
) -> io::Result<seekable_zstd_container::ReadStats> {
    let mut offset = 0u64;
    if total_size == 0 {
        reader.verify_all()?;
    }
    let step = ReaderOptions::default().max_range_bytes;
    while offset < total_size {
        let size = usize::try_from((total_size - offset).min(step as u64))
            .map_err(|_| io::Error::other("uncompressed span does not fit address space"))?;
        output.write_all(&reader.read_range(offset, size)?)?;
        offset += size as u64;
    }
    Ok(reader.stats())
}

fn verify(
    seed: u64,
    cases: usize,
    exercise_corrupt_index: bool,
    assert_range_equivalence: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if cases == 0 {
        return Err("cases must be positive".into());
    }
    if !assert_range_equivalence && !exercise_corrupt_index {
        return Err(
            "verify requires --assert-range-equivalence and/or --exercise-corrupt-index".into(),
        );
    }
    let data = deterministic_data(8 * 1024 * 1024, seed);
    let scratch = ScratchContainer::new("verify")?;
    let write_stats = {
        let mut output = File::create(scratch.path())?;
        write_container(
            &mut Cursor::new(&data),
            &mut output,
            &WriterOptions {
                frame_size: 128 * 1024,
                checksums: true,
                ..WriterOptions::default()
            },
        )?
    };
    if exercise_corrupt_index {
        let mut corrupted = fs::read(scratch.path())?;
        let last = corrupted
            .last_mut()
            .ok_or_else(|| io::Error::other("generated container is empty"))?;
        *last ^= 0x01;
        if open_bytes(corrupted, ReaderOptions::default()).is_ok() {
            return Err("corrupt index was accepted".into());
        }
    }
    let mut reader = open_file(scratch.path(), ReaderOptions::default())?;
    reader.verify_all()?;
    if assert_range_equivalence {
        let mut random = Random::new(seed ^ 0xA5A5_51D3_6712_2B19);
        for _ in 0..cases {
            let offset = random.next() % data.len() as u64;
            let remaining = data.len() as u64 - offset;
            let length = 1 + (random.next() as usize % 4096).min(remaining as usize - 1);
            let actual = reader.read_range(offset, length)?;
            let start = offset as usize;
            if actual != data[start..start + length] {
                return Err(
                    format!("range mismatch at offset {offset} with length {length}").into(),
                );
            }
        }
    }
    print_read_stats("verified", data.len() as u64, reader.stats());
    println!(
        "index check passed; seed={seed}, cases={cases}, frames={}, container_bytes={}",
        write_stats.frame_count, write_stats.container_bytes
    );
    Ok(())
}

fn benchmark(
    input_mib: u64,
    queries: usize,
    range_bytes: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    if input_mib == 0 || queries == 0 || range_bytes == 0 {
        return Err("input-mib, queries, and range-bytes must be positive".into());
    }
    let bytes = input_mib
        .checked_mul(1024 * 1024)
        .and_then(|size| usize::try_from(size).ok())
        .ok_or("benchmark input size exceeds address space")?;
    let data = deterministic_data(bytes, 0xBADC_0FFE_E0DD_F00D);
    let scratch = ScratchContainer::new("benchmark")?;
    let write_stats = {
        let mut output = File::create(scratch.path())?;
        write_container(
            &mut Cursor::new(&data),
            &mut output,
            &WriterOptions {
                frame_size: 256 * 1024,
                ..WriterOptions::default()
            },
        )?
    };
    let mut reader = open_file(scratch.path(), ReaderOptions::default())?;
    if range_bytes > ReaderOptions::default().max_range_bytes || range_bytes > data.len() {
        return Err("range-bytes exceeds benchmark or reader limits".into());
    }
    let mut random = Random::new(0x7120_1712_5EED);
    let started = Instant::now();
    for _ in 0..queries {
        let last_offset = data.len() - range_bytes;
        let offset = (random.next() % (last_offset as u64 + 1)) as usize;
        let actual = reader.read_range(offset as u64, range_bytes)?;
        if actual != data[offset..offset + range_bytes] {
            return Err(format!("benchmark range mismatch at offset {offset}").into());
        }
    }
    let elapsed = started.elapsed();
    let stats = reader.stats();
    println!(
        "benchmark input_bytes={} container_bytes={} frames={} queries={} range_bytes={} elapsed_ms={} compressed_bytes_read={} decompressed_bytes_produced={} frames_decoded={} cache_hits={}",
        data.len(),
        write_stats.container_bytes,
        write_stats.frame_count,
        queries,
        range_bytes,
        elapsed.as_millis(),
        stats.compressed_bytes_read,
        stats.decompressed_bytes_produced,
        stats.frames_decoded,
        stats.cache_hits
    );
    Ok(())
}

fn print_read_stats(action: &str, output_bytes: u64, stats: seekable_zstd_container::ReadStats) {
    println!(
        "{action} output_bytes={output_bytes} compressed_bytes_read={} decompressed_bytes_produced={} frames_decoded={} cache_hits={}",
        stats.compressed_bytes_read,
        stats.decompressed_bytes_produced,
        stats.frames_decoded,
        stats.cache_hits
    );
}

fn deterministic_data(len: usize, seed: u64) -> Vec<u8> {
    let mut data = vec![0u8; len];
    let mut random = Random::new(seed);
    for bytes in data.chunks_mut(8) {
        let word = random.next().to_le_bytes();
        bytes.copy_from_slice(&word[..bytes.len()]);
    }
    data
}

struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

struct ScratchContainer(PathBuf);

impl ScratchContainer {
    fn new(label: &str) -> io::Result<Self> {
        let dir = Path::new("target");
        fs::create_dir_all(dir)?;
        let id = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        Ok(Self(dir.join(format!(
            "seekable-{label}-{}-{id}.szst",
            std::process::id()
        ))))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchContainer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
