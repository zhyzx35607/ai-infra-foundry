//! Create small, deterministic GGUF files for manual and CLI verification.
//! Usage: cargo run --bin fixture-gen -- path.gguf [--bad-offset|--truncated-metadata|--duplicate-key|--sparse-large]
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};

fn u32w(w: &mut impl Write, x: u32) -> io::Result<()> {
    w.write_all(&x.to_le_bytes())
}
fn u64w(w: &mut impl Write, x: u64) -> io::Result<()> {
    w.write_all(&x.to_le_bytes())
}
fn string(w: &mut impl Write, s: &str) -> io::Result<()> {
    u64w(w, s.len() as u64)?;
    w.write_all(s.as_bytes())
}

fn metadata(w: &mut impl Write, duplicate: bool) -> io::Result<()> {
    let entries = [
        ("general.architecture", 8, "llama"),
        ("general.name", 8, "fixture"),
        ("general.description", 8, "synthetic GGUF"),
    ];
    for (key, ty, value) in entries {
        string(w, key)?;
        u32w(w, ty)?;
        string(w, value)?;
    }
    string(w, "fixture.count")?;
    u32w(w, 4)?;
    u32w(w, 4096)?;
    string(w, "fixture.enabled")?;
    u32w(w, 7)?;
    w.write_all(&[1])?;
    string(w, "fixture.labels")?;
    u32w(w, 9)?;
    u32w(w, 8)?;
    u64w(w, 2)?;
    string(w, "alpha")?;
    string(w, "beta")?;
    string(w, "fixture.ratio")?;
    u32w(w, 6)?;
    w.write_all(&0.125f32.to_le_bytes())?;
    if duplicate {
        string(w, "fixture.count")?;
        u32w(w, 4)?;
        u32w(w, 2)?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap_or_else(|| "valid.gguf".into());
    let mode = args.next().unwrap_or_default();
    let bad_offset = mode == "--bad-offset";
    let truncated = mode == "--truncated-metadata";
    let duplicate = mode == "--duplicate-key";
    let sparse_large = mode == "--sparse-large";
    if !mode.is_empty()
        && ![
            "--bad-offset",
            "--truncated-metadata",
            "--duplicate-key",
            "--sparse-large",
        ]
        .contains(&mode.as_str())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unknown fixture mode {mode}"),
        ));
    }

    let mut f = File::create(path)?;
    f.write_all(b"GGUF")?;
    u32w(&mut f, 3)?;
    u64w(&mut f, 2)?;
    u64w(&mut f, if duplicate || truncated { 8 } else { 7 })?;
    metadata(&mut f, duplicate)?;
    if truncated {
        // Declare a string longer than the remaining file to exercise bounded metadata reads.
        string(&mut f, "fixture.truncated")?;
        u32w(&mut f, 8)?;
        u64w(&mut f, 32)?;
        f.write_all(b"short")?;
        return Ok(());
    }

    let first_offset = if bad_offset { 1 } else { 0 };
    for (name, dim, ty, offset) in [("matrix", 64, 2, first_offset), ("quantized", 64, 8, 4096)] {
        string(&mut f, name)?;
        u32w(&mut f, 1)?;
        u64w(&mut f, dim)?;
        u32w(&mut f, ty)?;
        u64w(&mut f, offset)?;
    }
    let pos = f.stream_position()?;
    let data_start = (pos + 31) & !31;
    f.write_all(&vec![0; (data_start - pos) as usize])?;
    // Tensor 0 needs 36 bytes and tensor 1 needs 68 bytes at relative offset 4096.
    // set_len creates a sparse payload region without allocating its contents in memory.
    let end = data_start
        + if sparse_large {
            8 * 1024 * 1024 * 1024
        } else {
            4096 + 68
        };
    f.seek(SeekFrom::Start(end - 1))?;
    f.write_all(&[0])?;
    Ok(())
}
