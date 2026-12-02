use std::io::{self, Read, Write};

const MAGIC: &[u8; 8] = b"PCRCBLK\0";
const FOOTER: &[u8; 8] = b"PCRCIDX\0";
const VERSION: u16 = 1;
const BLOCK_MAGIC: &[u8; 4] = b"BLK1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_key_size: usize,
    pub max_value_size: usize,
    pub max_block_size: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_key_size: 1 << 20,
            max_value_size: 16 << 20,
            max_block_size: 64 << 20,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EncoderConfig {
    pub block_records: usize,
    pub restart_interval: usize,
    pub limits: Limits,
}
impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            block_records: 128,
            restart_interval: 16,
            limits: Limits::default(),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(&'static str),
    Limit(&'static str),
    Checksum { block: usize },
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Invalid(s) => write!(f, "invalid codec data: {s}"),
            Self::Limit(s) => write!(f, "configured limit exceeded: {s}"),
            Self::Checksum { block } => write!(f, "checksum mismatch in block {block}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Debug)]
struct BlockMeta {
    offset: u64,
    len: u32,
    first: Vec<u8>,
    last: Vec<u8>,
    count: u32,
}

pub struct Encoder<W: Write> {
    out: W,
    cfg: EncoderConfig,
    pending: Vec<Record>,
    index: Vec<BlockMeta>,
    previous: Option<Vec<u8>>,
    position: u64,
}
impl<W: Write> Encoder<W> {
    pub fn new(mut out: W, cfg: EncoderConfig) -> Result<Self, Error> {
        if cfg.block_records == 0 || cfg.restart_interval == 0 {
            return Err(Error::Invalid(
                "block and restart intervals must be nonzero",
            ));
        }
        out.write_all(MAGIC)?;
        out.write_all(&VERSION.to_le_bytes())?;
        Ok(Self {
            out,
            cfg,
            pending: Vec::new(),
            index: Vec::new(),
            previous: None,
            position: 10,
        })
    }
    pub fn push(&mut self, key: &[u8], value: &[u8]) -> Result<(), Error> {
        if key.len() > self.cfg.limits.max_key_size {
            return Err(Error::Limit("key size"));
        }
        if value.len() > self.cfg.limits.max_value_size {
            return Err(Error::Limit("value size"));
        }
        if self.previous.as_deref().is_some_and(|p| p >= key) {
            return Err(Error::Invalid("keys must be strictly increasing"));
        }
        self.previous = Some(key.to_vec());
        self.pending.push(Record {
            key: key.to_vec(),
            value: value.to_vec(),
        });
        if self.pending.len() >= self.cfg.block_records {
            self.flush_block()?;
        }
        Ok(())
    }
    fn flush_block(&mut self) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut payload = Vec::new();
        let mut restarts = Vec::new();
        let mut prev: &[u8] = &[];
        for (i, rec) in self.pending.iter().enumerate() {
            let restart = i % self.cfg.restart_interval == 0;
            if restart {
                restarts.push(
                    u32::try_from(payload.len()).map_err(|_| Error::Limit("block allocation"))?,
                );
            }
            let shared = if restart {
                0
            } else {
                common_prefix(prev, &rec.key)
            };
            put_varint(&mut payload, shared as u64);
            put_varint(&mut payload, (rec.key.len() - shared) as u64);
            put_varint(&mut payload, rec.value.len() as u64);
            payload.extend_from_slice(&rec.key[shared..]);
            payload.extend_from_slice(&rec.value);
            prev = &rec.key;
            if payload.len().saturating_add(restarts.len() * 4) > self.cfg.limits.max_block_size {
                return Err(Error::Limit("block allocation"));
            }
        }
        let mut body = Vec::new();
        body.extend_from_slice(BLOCK_MAGIC);
        body.extend_from_slice(&(self.pending.len() as u32).to_le_bytes());
        body.extend_from_slice(&(restarts.len() as u32).to_le_bytes());
        body.extend_from_slice(&(self.cfg.restart_interval as u32).to_le_bytes());
        for r in &restarts {
            body.extend_from_slice(&r.to_le_bytes());
        }
        body.extend_from_slice(&payload);
        let checksum = crc32(&body);
        let offset = self.position;
        self.out.write_all(&(body.len() as u32).to_le_bytes())?;
        self.out.write_all(&body)?;
        self.out.write_all(&checksum.to_le_bytes())?;
        self.position = self
            .position
            .checked_add(body.len() as u64 + 8)
            .ok_or(Error::Limit("file size"))?;
        self.index.push(BlockMeta {
            offset,
            len: (body.len() + 8) as u32,
            first: self.pending[0].key.clone(),
            last: self.pending.last().expect("nonempty").key.clone(),
            count: self.pending.len() as u32,
        });
        self.pending.clear();
        Ok(())
    }
    pub fn finish(mut self) -> Result<W, Error> {
        self.flush_block()?;
        let start = self.position;
        self.out.write_all(FOOTER)?;
        self.out
            .write_all(&(self.index.len() as u32).to_le_bytes())?;
        for b in &self.index {
            self.out.write_all(&b.offset.to_le_bytes())?;
            self.out.write_all(&b.len.to_le_bytes())?;
            self.out.write_all(&b.count.to_le_bytes())?;
            put_varint_writer(&mut self.out, b.first.len() as u64)?;
            self.out.write_all(&b.first)?;
            put_varint_writer(&mut self.out, b.last.len() as u64)?;
            self.out.write_all(&b.last)?;
        }
        self.out.write_all(&start.to_le_bytes())?;
        self.out.write_all(b"PCRCEOF\0")?;
        self.out.flush()?;
        Ok(self.out)
    }
}

pub fn encode<W: Write>(mut writer: W, records: &[Record], cfg: EncoderConfig) -> Result<W, Error> {
    // Generic streaming output cannot expose position, so buffer the compact file and write once.
    let mut enc = Encoder::new(Vec::new(), cfg)?;
    for r in records {
        enc.push(&r.key, &r.value)?;
    }
    writer.write_all(&enc.finish()?)?;
    Ok(writer)
}

pub struct IndexedReader {
    bytes: Vec<u8>,
    blocks: Vec<BlockMeta>,
    limits: Limits,
}
impl IndexedReader {
    pub fn open<R: Read>(input: R, limits: Limits) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        input
            .take((limits.max_block_size as u64).saturating_mul(1_000_000))
            .read_to_end(&mut bytes)?;
        if bytes.len() < 26 || &bytes[..8] != MAGIC || read_u16(&bytes, 8)? != VERSION {
            return Err(Error::Invalid("header or version"));
        }
        if &bytes[bytes.len() - 8..] != b"PCRCEOF\0" {
            return Err(Error::Invalid("missing footer"));
        }
        let footer_at = read_u64(&bytes, bytes.len() - 16)? as usize;
        if footer_at + 12 > bytes.len() - 16 || &bytes[footer_at..footer_at + 8] != FOOTER {
            return Err(Error::Invalid("index footer"));
        }
        let n = read_u32(&bytes, footer_at + 8)? as usize;
        let mut pos = footer_at + 12;
        let mut blocks = Vec::with_capacity(n);
        for _ in 0..n {
            let offset = read_u64(&bytes, pos)?;
            pos += 8;
            let len = read_u32(&bytes, pos)?;
            pos += 4;
            let count = read_u32(&bytes, pos)?;
            pos += 4;
            let (first, p) = read_bytes(&bytes, pos, limits.max_key_size)?;
            pos = p;
            let (last, p) = read_bytes(&bytes, pos, limits.max_key_size)?;
            pos = p;
            blocks.push(BlockMeta {
                offset,
                len,
                first,
                last,
                count,
            });
        }
        if pos != bytes.len() - 16 {
            return Err(Error::Invalid("index length"));
        }
        for pair in blocks.windows(2) {
            if pair[0].last >= pair[1].first {
                return Err(Error::Invalid("index ordering"));
            }
        }
        Ok(Self {
            bytes,
            blocks,
            limits,
        })
    }
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
    pub fn lookup(&self, key: &[u8]) -> Result<Option<Record>, Error> {
        let i = self.blocks.partition_point(|b| b.last.as_slice() < key);
        if i == self.blocks.len() || self.blocks[i].first.as_slice() > key {
            return Ok(None);
        }
        Ok(self.read_block(i)?.into_iter().find(|r| r.key == key))
    }
    pub fn range(&self, start: &[u8], end: &[u8]) -> Result<Vec<Record>, Error> {
        if start > end {
            return Err(Error::Invalid("range start exceeds end"));
        }
        let mut out = Vec::new();
        for (i, b) in self.blocks.iter().enumerate() {
            if b.last.as_slice() < start {
                continue;
            } else if b.first.as_slice() > end {
                break;
            }
            out.extend(
                self.read_block(i)?
                    .into_iter()
                    .filter(|r| r.key.as_slice() >= start && r.key.as_slice() <= end),
            );
        }
        Ok(out)
    }
    pub fn verify(&self) -> Result<(), Error> {
        for i in 0..self.blocks.len() {
            self.read_block(i)?;
        }
        Ok(())
    }
    fn read_block(&self, i: usize) -> Result<Vec<Record>, Error> {
        let m = &self.blocks[i];
        let off = m.offset as usize;
        let len = read_u32(&self.bytes, off)? as usize;
        if len + 8 != m.len as usize || len > self.limits.max_block_size {
            return Err(Error::Limit("block allocation"));
        }
        let body = &self.bytes[off + 4..off + 4 + len];
        let expected = read_u32(&self.bytes, off + 4 + len)?;
        if crc32(body) != expected {
            return Err(Error::Checksum { block: i });
        }
        if body.len() < 16 || &body[..4] != BLOCK_MAGIC {
            return Err(Error::Invalid("block header"));
        }
        let count = read_u32(body, 4)? as usize;
        let nr = read_u32(body, 8)? as usize;
        let interval = read_u32(body, 12)? as usize;
        if interval == 0 || nr != count.div_ceil(interval) {
            return Err(Error::Invalid("restart metadata"));
        }
        let table_end = 16usize
            .checked_add(nr.checked_mul(4).ok_or(Error::Invalid("restart table"))?)
            .ok_or(Error::Invalid("restart table"))?;
        if table_end > body.len() || count != m.count as usize {
            return Err(Error::Invalid("block metadata"));
        }
        let payload = &body[table_end..];
        let mut restarts = Vec::with_capacity(nr);
        for j in 0..nr {
            restarts.push(read_u32(body, 16 + j * 4)? as usize);
        }
        if restarts.first() != Some(&0)
            || restarts.windows(2).any(|w| w[0] >= w[1])
            || restarts.iter().any(|r| *r >= payload.len())
        {
            return Err(Error::Invalid("restart offsets"));
        }
        let mut p = 0;
        let mut prev = Vec::new();
        let mut records = Vec::with_capacity(count);
        for ri in 0..count {
            let record_at = p;
            let expected_restart = ri % interval == 0;
            if expected_restart && restarts[ri / interval] != record_at {
                return Err(Error::Invalid("restart offset mismatch"));
            }
            let (shared, a) = get_varint(payload, p)?;
            let (suffix, b) = get_varint(payload, a)?;
            let (vlen, c) = get_varint(payload, b)?;
            p = c;
            let shared = usize::try_from(shared).map_err(|_| Error::Invalid("key prefix"))?;
            let suffix = usize::try_from(suffix).map_err(|_| Error::Invalid("key size"))?;
            let vlen = usize::try_from(vlen).map_err(|_| Error::Invalid("value size"))?;
            if (expected_restart && shared != 0)
                || shared > prev.len()
                || suffix > self.limits.max_key_size
                || shared.saturating_add(suffix) > self.limits.max_key_size
                || vlen > self.limits.max_value_size
            {
                return Err(Error::Invalid("record lengths"));
            }
            let end = p
                .checked_add(suffix)
                .and_then(|x| x.checked_add(vlen))
                .ok_or(Error::Invalid("record lengths"))?;
            if end > payload.len() {
                return Err(Error::Invalid("truncated record"));
            }
            let mut key = prev[..shared].to_vec();
            key.extend_from_slice(&payload[p..p + suffix]);
            p += suffix;
            let value = payload[p..p + vlen].to_vec();
            p += vlen;
            if records.last().is_some_and(|r: &Record| r.key >= key) {
                return Err(Error::Invalid("block key ordering"));
            }
            prev = key.clone();
            records.push(Record { key, value });
        }
        if p != payload.len()
            || records.first().is_none_or(|r| r.key != m.first)
            || records.last().is_none_or(|r| r.key != m.last)
        {
            return Err(Error::Invalid("block/index mismatch"));
        }
        Ok(records)
    }
}

fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}
fn put_varint(dst: &mut Vec<u8>, mut v: u64) {
    while v >= 128 {
        dst.push((v as u8) | 128);
        v >>= 7;
    }
    dst.push(v as u8);
}
fn put_varint_writer<W: Write>(w: &mut W, mut v: u64) -> io::Result<()> {
    while v >= 128 {
        w.write_all(&[(v as u8) | 128])?;
        v >>= 7;
    }
    w.write_all(&[v as u8])
}
fn get_varint(b: &[u8], mut p: usize) -> Result<(u64, usize), Error> {
    let mut out = 0u64;
    for shift in (0..70).step_by(7) {
        let x = *b.get(p).ok_or(Error::Invalid("truncated varint"))?;
        p += 1;
        if shift == 63 && x > 1 {
            return Err(Error::Invalid("varint overflow"));
        }
        out |= ((x & 127) as u64) << shift;
        if x & 128 == 0 {
            return Ok((out, p));
        }
    }
    Err(Error::Invalid("varint overflow"))
}
fn read_bytes(b: &[u8], p: usize, max: usize) -> Result<(Vec<u8>, usize), Error> {
    let (n, p) = get_varint(b, p)?;
    let n = usize::try_from(n).map_err(|_| Error::Invalid("index key length"))?;
    if n > max {
        return Err(Error::Limit("index key size"));
    }
    let e = p.checked_add(n).ok_or(Error::Invalid("index key length"))?;
    Ok((
        b.get(p..e)
            .ok_or(Error::Invalid("truncated index"))?
            .to_vec(),
        e,
    ))
}
fn read_u16(b: &[u8], p: usize) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(
        b.get(p..p + 2)
            .ok_or(Error::Invalid("truncated integer"))?
            .try_into()
            .unwrap(),
    ))
}
fn read_u32(b: &[u8], p: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        b.get(p..p + 4)
            .ok_or(Error::Invalid("truncated integer"))?
            .try_into()
            .unwrap(),
    ))
}
fn read_u64(b: &[u8], p: usize) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(
        b.get(p..p + 8)
            .ok_or(Error::Invalid("truncated integer"))?
            .try_into()
            .unwrap(),
    ))
}
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ ((0u32.wrapping_sub(crc & 1)) & 0xedb88320);
        }
    }
    !crc
}
