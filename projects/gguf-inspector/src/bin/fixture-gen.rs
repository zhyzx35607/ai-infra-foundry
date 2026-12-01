use std::fs::File;
use std::io::{self, Write};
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
fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap_or_else(|| "valid.gguf".into());
    let bad = args.any(|a| a == "--bad-offset");
    let mut f = File::create(path)?;
    f.write_all(b"GGUF")?;
    u32w(&mut f, 3)?;
    u64w(&mut f, 2)?;
    u64w(&mut f, 6)?;
    let metas = [
        ("general.architecture", 8, "llama"),
        ("general.name", 8, "fixture"),
        ("general.description", 8, "synthetic"),
    ];
    for (k, ty, v) in metas {
        string(&mut f, k)?;
        u32w(&mut f, ty)?;
        string(&mut f, v)?;
    }
    string(&mut f, "fixture.count")?;
    u32w(&mut f, 4)?;
    u32w(&mut f, 4096)?;
    string(&mut f, "fixture.enabled")?;
    u32w(&mut f, 7)?;
    f.write_all(&[1])?;
    string(&mut f, "fixture.labels")?;
    u32w(&mut f, 9)?;
    u32w(&mut f, 8)?;
    u64w(&mut f, 2)?;
    string(&mut f, "alpha")?;
    string(&mut f, "beta")?;
    let align = (32 - (f.stream_position()? % 32)) % 32;
    f.write_all(&vec![0; align as usize])?;
    for (name, dim, ty, offset) in [
        ("matrix", 64, 2, if bad { 96 } else { 0 }),
        ("quantized", 64, 8, 4096),
    ] {
        string(&mut f, name)?;
        u32w(&mut f, 1)?;
        u64w(&mut f, dim)?;
        u32w(&mut f, ty)?;
        u64w(&mut f, offset)?;
    }
    let pos = f.stream_position()?;
    let data_start = (pos + 31) & !31;
    f.write_all(&vec![0; (data_start - pos) as usize])?;
    f.set_len(data_start + 4096)?;
    Ok(())
}
