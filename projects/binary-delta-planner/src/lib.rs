//! Bounded-memory content-defined binary delta planning and application.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub min: usize,
    pub target: usize,
    pub max: usize,
    pub buffer: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            min: 2048,
            target: 8192,
            max: 32768,
            buffer: 65536,
        }
    }
}
impl Config {
    pub fn validate(self) -> io::Result<Self> {
        if self.min == 0
            || self.min > self.target
            || self.target > self.max
            || self.max > u32::MAX as usize
            || self.buffer < self.max
        {
            return Err(invalid(
                "require 0 < min <= target <= max <= buffer, with max <= u32::MAX",
            ));
        }
        Ok(self)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Operation {
    Copy { offset: u64, len: u64 },
    Insert { offset: u64, len: u64 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub source_len: u64,
    pub target_len: u64,
    pub source_sha256: String,
    pub target_sha256: String,
    pub operations: Vec<Operation>,
    pub payload: String,
    pub estimated_transfer_bytes: u64,
    pub peak_buffer_bytes: usize,
}

fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn corrupt(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn digest(path: &Path, buf: usize) -> io::Result<(u64, String)> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut n = 0u64;
    let mut b = vec![0; buf.max(1)];
    loop {
        let k = f.read(&mut b)?;
        if k == 0 {
            break;
        }
        h.update(&b[..k]);
        n = n
            .checked_add(k as u64)
            .ok_or_else(|| corrupt("file length overflow"))?;
    }
    Ok((n, format!("{:x}", h.finalize())))
}
pub fn verify_digest(path: &Path) -> io::Result<String> {
    digest(path, 65536).map(|x| x.1)
}

const WINDOW: usize = 64;
const POLY: u64 = 0x95ac_9329_ac4b_c9b5;
fn append_fp(fp: u64, b: u8) -> u64 {
    (fp << 8 | b as u64) ^ if fp & (1 << 56) != 0 { POLY } else { 0 }
}
fn multiply(mut a: u64, mut b: u64) -> u64 {
    let mut out = 0;
    while b != 0 {
        if b & 1 != 0 {
            out ^= a;
        }
        b >>= 1;
        a = append_fp(a, 0);
    }
    out
}
fn mask(target: usize) -> u64 {
    (target.next_power_of_two() - 1) as u64
}

/// Reports content-defined chunks while retaining at most one configured max-size chunk.
fn chunks<R: Read>(
    r: &mut R,
    c: Config,
    mut emit: impl FnMut(u64, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut input = vec![0; c.buffer];
    let mut chunk = Vec::with_capacity(c.max);
    let (mut fp, mut used, mut pos, mut offset) = (0u64, 0usize, 0usize, 0u64);
    let mut ring = [0u8; WINDOW];
    let out_factor = (0..WINDOW).fold(1u64, |x, _| append_fp(x, 0));
    loop {
        let n = r.read(&mut input)?;
        if n == 0 {
            break;
        }
        for &b in &input[..n] {
            if used == WINDOW {
                fp ^= multiply(ring[pos] as u64, out_factor);
            } else {
                used += 1;
            }
            ring[pos] = b;
            pos = (pos + 1) % WINDOW;
            fp = append_fp(fp, b);
            chunk.push(b);
            let len = chunk.len();
            if len >= c.min && ((fp & mask(c.target)) == 0 || len >= c.max) {
                emit(offset, &chunk)?;
                offset = offset
                    .checked_add(len as u64)
                    .ok_or_else(|| corrupt("offset overflow"))?;
                chunk.clear();
                fp = 0;
                used = 0;
                pos = 0;
                ring = [0; WINDOW];
            }
        }
    }
    if !chunk.is_empty() {
        emit(offset, &chunk)?;
    }
    Ok(())
}
fn hash(b: &[u8]) -> [u8; 32] {
    Sha256::digest(b).into()
}
fn range_eq(p: &Path, o: u64, b: &[u8]) -> io::Result<bool> {
    let mut f = File::open(p)?;
    f.seek(SeekFrom::Start(o))?;
    let mut x = vec![0; b.len()];
    match f.read_exact(&mut x) {
        Ok(()) => Ok(x == b),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn plan(
    source: &Path,
    target: &Path,
    manifest: &Path,
    payload: &Path,
    cfg: Config,
) -> io::Result<Manifest> {
    let c = cfg.validate()?;
    let (sl, sh) = digest(source, c.buffer)?;
    let (tl, th) = digest(target, c.buffer)?;
    // SHA-256 plus length is the lookup key; sorted offsets make duplicate matches stable.
    let mut index: BTreeMap<([u8; 32], usize), Vec<u64>> = BTreeMap::new();
    chunks(&mut File::open(source)?, c, |o, b| {
        index.entry((hash(b), b.len())).or_default().push(o);
        Ok(())
    })?;
    let mut pf = File::create(payload)?;
    let mut ops = Vec::new();
    let mut po = 0u64;
    chunks(&mut File::open(target)?, c, |_, b| {
        let key = (hash(b), b.len());
        let mut found = None;
        if let Some(offsets) = index.get(&key) {
            for &o in offsets {
                if range_eq(source, o, b)? {
                    found = Some(o);
                    break;
                }
            }
        }
        if let Some(o) = found {
            ops.push(Operation::Copy {
                offset: o,
                len: b.len() as u64,
            });
        } else {
            pf.write_all(b)?;
            ops.push(Operation::Insert {
                offset: po,
                len: b.len() as u64,
            });
            po = po
                .checked_add(b.len() as u64)
                .ok_or_else(|| corrupt("payload length overflow"))?;
        }
        Ok(())
    })?;
    pf.flush()?;
    let m = Manifest {
        version: 1,
        source_len: sl,
        target_len: tl,
        source_sha256: sh,
        target_sha256: th,
        operations: ops,
        payload: payload
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        estimated_transfer_bytes: po,
        peak_buffer_bytes: c.buffer + c.max + WINDOW,
    };
    serde_json::to_writer_pretty(File::create(manifest)?, &m)?;
    Ok(m)
}

pub fn apply(
    source: &Path,
    manifest: &Manifest,
    payload: &Path,
    out: &Path,
    buffer: usize,
) -> io::Result<()> {
    if manifest.version != 1 || buffer == 0 {
        return Err(invalid("unsupported manifest or zero buffer"));
    }
    let (len, h) = digest(source, buffer)?;
    if len != manifest.source_len || h != manifest.source_sha256 {
        return Err(corrupt("source digest mismatch"));
    }
    let mut s = File::open(source)?;
    let mut p = File::open(payload)?;
    let payload_len = p.metadata()?.len();
    let mut o = File::create(out)?;
    let mut written = 0u64;
    let mut inserts = 0u64;
    for op in &manifest.operations {
        let (offset, n, is_insert) = match op {
            Operation::Copy { offset, len } => (*offset, *len, false),
            Operation::Insert { offset, len } => (*offset, *len, true),
        };
        let bound = if is_insert {
            payload_len
        } else {
            manifest.source_len
        };
        if n == 0
            || offset.checked_add(n).is_none_or(|end| end > bound)
            || n > manifest.target_len.saturating_sub(written)
        {
            return Err(corrupt("operation range exceeds input or target"));
        }
        if is_insert {
            inserts = inserts
                .checked_add(n)
                .ok_or_else(|| corrupt("insert length overflow"))?;
        }
        let reader: &mut dyn Read = if is_insert {
            p.seek(SeekFrom::Start(offset))?;
            &mut p
        } else {
            s.seek(SeekFrom::Start(offset))?;
            &mut s
        };
        copy_n(reader, &mut o, n, buffer)?;
        written += n;
    }
    if written != manifest.target_len
        || inserts != manifest.estimated_transfer_bytes
        || inserts != payload_len
    {
        return Err(corrupt("operation or payload length mismatch"));
    }
    o.flush()?;
    drop(o);
    if verify_digest(out)? != manifest.target_sha256 {
        return Err(corrupt("target digest mismatch"));
    }
    Ok(())
}
fn copy_n<R: Read + ?Sized, W: Write>(
    r: &mut R,
    w: &mut W,
    mut n: u64,
    b: usize,
) -> io::Result<()> {
    let mut x = vec![0; b.max(1)];
    while n > 0 {
        let k = (n.min(x.len() as u64)) as usize;
        r.read_exact(&mut x[..k])?;
        w.write_all(&x[..k])?;
        n -= k as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn chunk_boundaries_are_reader_block_independent_and_bounded() {
        let c = Config {
            min: 16,
            target: 32,
            max: 64,
            buffer: 17,
        };
        let data = (0..2048).map(|i| (i * 73) as u8).collect::<Vec<_>>();
        fn collect<R: Read>(r: &mut R, c: Config) -> Vec<(u64, usize)> {
            let mut v = Vec::new();
            chunks(r, c, |o, b| {
                v.push((o, b.len()));
                Ok(())
            })
            .unwrap();
            v
        }
        let one = collect(&mut Cursor::new(data.clone()), c);
        let two = collect(&mut Cursor::new(data), c);
        assert_eq!(one, two);
        assert!(one.iter().all(|x| x.1 <= c.max));
        assert_eq!(one.iter().map(|x| x.1).sum::<usize>(), 2048);
    }
    #[test]
    fn deterministic_plan_applies_and_rejects_corrupt_payload() {
        let d = std::env::temp_dir().join(format!("binary-delta-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (s, t, m, p, o) = (
            d.join("s"),
            d.join("t"),
            d.join("m"),
            d.join("p"),
            d.join("o"),
        );
        let src = vec![b'x'; 4096];
        let mut target = src.clone();
        target.splice(1900..1910, b"abcdefghij".iter().copied());
        std::fs::write(&s, &src).unwrap();
        std::fs::write(&t, &target).unwrap();
        let c = Config {
            min: 32,
            target: 64,
            max: 128,
            buffer: 256,
        };
        let a = plan(&s, &t, &m, &p, c).unwrap();
        let encoded = serde_json::to_vec(&a).unwrap();
        let b = plan(&s, &t, &m, &p, c).unwrap();
        assert_eq!(encoded, serde_json::to_vec(&b).unwrap());
        apply(&s, &a, &p, &o, 64).unwrap();
        assert_eq!(std::fs::read(&o).unwrap(), target);
        std::fs::write(&p, b"tampered").unwrap();
        assert!(apply(&s, &a, &p, &o, 64).is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}
