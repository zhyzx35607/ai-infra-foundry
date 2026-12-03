use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const SIGNATURE_MAGIC: &[u8; 4] = b"RDSG";
const DELTA_MAGIC: &[u8; 4] = b"RDSD";
const FORMAT_VERSION: u16 = 1;
const COPY_OPCODE: u8 = 0;
const LITERAL_OPCODE: u8 = 1;
const END_OPCODE: u8 = 255;
const MAX_BLOCK_SIZE: u32 = 64 * 1024 * 1024;
const IO_BUFFER_SIZE: usize = 64 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    InvalidInput(String),
    Corrupt(String),
    LimitExceeded(&'static str),
    UnsupportedVersion(u16),
    DigestMismatch(&'static str),
    Allocation,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "I/O error: {error}"),
            Self::InvalidInput(message) => write!(f, "invalid input: {message}"),
            Self::Corrupt(message) => write!(f, "corrupt data: {message}"),
            Self::LimitExceeded(limit) => write!(f, "configured limit exceeded: {limit}"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported format version {version}")
            }
            Self::DigestMismatch(what) => write!(f, "{what} digest mismatch"),
            Self::Allocation => f.write_str("memory allocation failed"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BlockSignature {
    offset: u64,
    len: u32,
    weak: u32,
    strong: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Signature {
    block_size: u32,
    basis_len: u64,
    basis_digest: [u8; 32],
    blocks: Vec<BlockSignature>,
}

impl Signature {
    /// Build a signature in one pass. `max_table_bytes` bounds the retained
    /// block records; the block scratch buffer is at most `block_size` bytes.
    pub fn build<R: Read>(mut basis: R, block_size: u32, max_table_bytes: usize) -> Result<Self> {
        if block_size == 0 || block_size > MAX_BLOCK_SIZE {
            return Err(Error::InvalidInput(format!(
                "block size must be between 1 and {MAX_BLOCK_SIZE} bytes"
            )));
        }
        let mut block = Vec::new();
        block
            .try_reserve_exact(block_size as usize)
            .map_err(|_| Error::Allocation)?;
        block.resize(block_size as usize, 0);
        let mut blocks = Vec::new();
        let mut basis_len = 0_u64;
        let mut basis_hash = Sha256::new();
        loop {
            let len = fill_block(&mut basis, &mut block)?;
            if len == 0 {
                break;
            }
            let new_count = blocks
                .len()
                .checked_add(1)
                .ok_or(Error::LimitExceeded("signature table entries"))?;
            let table_bytes = new_count
                .checked_mul(size_of::<BlockSignature>())
                .ok_or(Error::LimitExceeded("signature table bytes"))?;
            if table_bytes > max_table_bytes {
                return Err(Error::LimitExceeded("signature table bytes"));
            }
            let offset = basis_len;
            basis_len = basis_len
                .checked_add(len as u64)
                .ok_or_else(|| Error::InvalidInput("basis length overflow".into()))?;
            let bytes = &block[..len];
            basis_hash.update(bytes);
            reserve_signature_slot(&mut blocks, max_table_bytes)?;
            blocks.push(BlockSignature {
                offset,
                len: len as u32,
                weak: weak_checksum(bytes),
                strong: sha256(bytes),
            });
        }
        blocks.sort_unstable_by_key(|entry| (entry.weak, entry.len, entry.offset));
        Ok(Self {
            block_size,
            basis_len,
            basis_digest: basis_hash.finalize().into(),
            blocks,
        })
    }

    pub fn block_size(&self) -> u32 {
        self.block_size
    }

    pub fn basis_len(&self) -> u64 {
        self.basis_len
    }

    pub fn basis_digest(&self) -> &[u8; 32] {
        &self.basis_digest
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn block_len(&self, index: usize) -> Option<u32> {
        let offset = (index as u64).checked_mul(self.block_size as u64)?;
        let remaining = self.basis_len.checked_sub(offset)?;
        (remaining > 0).then_some(remaining.min(self.block_size as u64) as u32)
    }

    /// Allocated bytes occupied by signature records, excluding allocator metadata.
    pub fn estimated_memory_bytes(&self) -> usize {
        self.blocks.capacity() * size_of::<BlockSignature>()
    }

    pub fn write_to<W: Write>(&self, mut writer: W) -> Result<()> {
        writer.write_all(SIGNATURE_MAGIC)?;
        write_u16(&mut writer, FORMAT_VERSION)?;
        write_u32(&mut writer, self.block_size)?;
        write_u64(&mut writer, self.basis_len)?;
        writer.write_all(&self.basis_digest)?;
        write_u64(&mut writer, self.blocks.len() as u64)?;
        for block in &self.blocks {
            write_u64(&mut writer, block.offset)?;
            write_u32(&mut writer, block.len)?;
            write_u32(&mut writer, block.weak)?;
            writer.write_all(&block.strong)?;
        }
        Ok(())
    }

    pub fn read_from<R: Read>(mut reader: R, max_table_bytes: usize) -> Result<Self> {
        read_magic(&mut reader, SIGNATURE_MAGIC, "signature")?;
        read_version(&mut reader)?;
        let block_size = read_u32(&mut reader)?;
        if block_size == 0 || block_size > MAX_BLOCK_SIZE {
            return Err(Error::Corrupt("invalid signature block size".into()));
        }
        let basis_len = read_u64(&mut reader)?;
        let basis_digest = read_digest(&mut reader)?;
        let count_u64 = read_u64(&mut reader)?;
        let count = usize::try_from(count_u64)
            .map_err(|_| Error::LimitExceeded("signature table entries"))?;
        let expected_count = block_count_for(basis_len, block_size);
        if count != expected_count {
            return Err(Error::Corrupt(
                "signature block count does not cover basis".into(),
            ));
        }
        let table_bytes = count
            .checked_mul(size_of::<BlockSignature>())
            .ok_or(Error::LimitExceeded("signature table bytes"))?;
        if table_bytes > max_table_bytes {
            return Err(Error::LimitExceeded("signature table bytes"));
        }
        let mut blocks = Vec::new();
        blocks
            .try_reserve_exact(count)
            .map_err(|_| Error::Allocation)?;
        let allocated_table_bytes = blocks
            .capacity()
            .checked_mul(size_of::<BlockSignature>())
            .ok_or(Error::LimitExceeded("signature table bytes"))?;
        if allocated_table_bytes > max_table_bytes {
            return Err(Error::LimitExceeded("signature table bytes"));
        }
        for _ in 0..count {
            blocks.push(BlockSignature {
                offset: read_u64(&mut reader)?,
                len: read_u32(&mut reader)?,
                weak: read_u32(&mut reader)?,
                strong: read_digest(&mut reader)?,
            });
        }
        ensure_eof(&mut reader, "signature")?;
        blocks.sort_unstable_by_key(|entry| entry.offset);
        for (index, block) in blocks.iter().enumerate() {
            let offset = (index as u64)
                .checked_mul(block_size as u64)
                .ok_or_else(|| Error::Corrupt("signature offset overflow".into()))?;
            let remaining = basis_len
                .checked_sub(offset)
                .ok_or_else(|| Error::Corrupt("signature block offset exceeds basis".into()))?;
            let expected_len = remaining.min(block_size as u64) as u32;
            if block.offset != offset || block.len != expected_len || expected_len == 0 {
                return Err(Error::Corrupt("signature blocks are not canonical".into()));
            }
        }
        blocks.sort_unstable_by_key(|entry| (entry.weak, entry.len, entry.offset));
        Ok(Self {
            block_size,
            basis_len,
            basis_digest,
            blocks,
        })
    }
}

fn block_count_for(basis_len: u64, block_size: u32) -> usize {
    let size = block_size as u64;
    basis_len.div_ceil(size) as usize
}

fn reserve_signature_slot(blocks: &mut Vec<BlockSignature>, max_table_bytes: usize) -> Result<()> {
    let record_size = size_of::<BlockSignature>();
    let max_entries = max_table_bytes / record_size;
    if blocks.len() >= max_entries {
        return Err(Error::LimitExceeded("signature table bytes"));
    }
    if blocks.len() == blocks.capacity() {
        let doubled_capacity = blocks.capacity().saturating_mul(2).max(1);
        let desired_capacity = doubled_capacity.min(max_entries);
        blocks
            .try_reserve_exact(desired_capacity.saturating_sub(blocks.len()))
            .map_err(|_| Error::Allocation)?;
    }
    let allocated_bytes = blocks
        .capacity()
        .checked_mul(record_size)
        .ok_or(Error::LimitExceeded("signature table bytes"))?;
    if allocated_bytes > max_table_bytes {
        return Err(Error::LimitExceeded("signature table bytes"));
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Instruction {
    Copy { offset: u64, len: u64 },
    Literal(Vec<u8>),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MatchStats {
    pub weak_checks: u64,
    pub weak_hits: u64,
    pub weak_collisions: u64,
    pub strong_hashes: u64,
    pub copy_bytes: u64,
    pub literal_bytes: u64,
    pub instruction_count: u64,
    pub peak_buffer_bytes: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ApplyStats {
    pub output_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Delta {
    basis_len: u64,
    basis_digest: [u8; 32],
    target_len: u64,
    target_digest: [u8; 32],
    instructions: Vec<Instruction>,
}

impl Delta {
    /// Match a target byte stream against a previously built signature. The
    /// caller owns target storage; retained literals are coalesced in the delta.
    pub fn create(signature: &Signature, target: &[u8]) -> Result<(Self, MatchStats)> {
        let block_size = signature.block_size as usize;
        let short_len = signature
            .blocks
            .iter()
            .find(|block| block.len < signature.block_size)
            .map(|block| block.len as usize);
        let mut stats = MatchStats::default();
        let mut instructions = Vec::new();
        let mut pos = 0_usize;
        let mut full_roll = target.get(..block_size).map(RollingChecksum::new);
        let mut short_roll = short_len.and_then(|len| target.get(..len).map(RollingChecksum::new));

        while pos < target.len() {
            let mut matched = None;
            if target.len() - pos >= block_size {
                if let Some(rolling) = full_roll.as_ref() {
                    if let Some(offset) = find_match(
                        signature,
                        rolling.value(),
                        &target[pos..pos + block_size],
                        block_size as u32,
                        &mut stats,
                    ) {
                        matched = Some((offset, block_size));
                    }
                }
            }
            if matched.is_none() {
                if let Some(len) = short_len {
                    if target.len() - pos >= len {
                        if let Some(rolling) = short_roll.as_ref() {
                            if let Some(offset) = find_match(
                                signature,
                                rolling.value(),
                                &target[pos..pos + len],
                                len as u32,
                                &mut stats,
                            ) {
                                matched = Some((offset, len));
                            }
                        }
                    }
                }
            }
            if let Some((offset, len)) = matched {
                push_copy(&mut instructions, offset, len as u64)?;
                stats.copy_bytes = stats
                    .copy_bytes
                    .checked_add(len as u64)
                    .ok_or(Error::LimitExceeded("matched target bytes"))?;
                let next = pos + len;
                while pos < next {
                    advance_rolling(&mut full_roll, target, pos, block_size);
                    if let Some(short_size) = short_len {
                        advance_rolling(&mut short_roll, target, pos, short_size);
                    }
                    pos += 1;
                }
            } else {
                push_literal_byte(&mut instructions, target[pos])?;
                stats.literal_bytes = stats
                    .literal_bytes
                    .checked_add(1)
                    .ok_or(Error::LimitExceeded("literal bytes"))?;
                advance_rolling(&mut full_roll, target, pos, block_size);
                if let Some(short_size) = short_len {
                    advance_rolling(&mut short_roll, target, pos, short_size);
                }
                pos += 1;
            }
        }
        stats.instruction_count = instructions.len() as u64;
        let instruction_buffer_bytes = instructions
            .capacity()
            .saturating_mul(size_of::<Instruction>())
            .saturating_add(
                instructions
                    .iter()
                    .map(|instruction| match instruction {
                        Instruction::Copy { .. } => 0,
                        Instruction::Literal(bytes) => bytes.capacity(),
                    })
                    .sum::<usize>(),
            );
        stats.peak_buffer_bytes = signature
            .estimated_memory_bytes()
            .saturating_add(target.len())
            .saturating_add(instruction_buffer_bytes) as u64;
        Ok((
            Self {
                basis_len: signature.basis_len,
                basis_digest: signature.basis_digest,
                target_len: target.len() as u64,
                target_digest: sha256(target),
                instructions,
            },
            stats,
        ))
    }

    pub fn target_len(&self) -> u64 {
        self.target_len
    }

    pub fn target_digest(&self) -> &[u8; 32] {
        &self.target_digest
    }

    pub fn instruction_count(&self) -> usize {
        self.instructions.len()
    }

    pub fn write_to<W: Write>(&self, mut writer: W) -> Result<()> {
        writer.write_all(DELTA_MAGIC)?;
        write_u16(&mut writer, FORMAT_VERSION)?;
        write_u16(&mut writer, 0)?;
        write_u64(&mut writer, self.basis_len)?;
        writer.write_all(&self.basis_digest)?;
        for instruction in &self.instructions {
            match instruction {
                Instruction::Copy { offset, len } => {
                    writer.write_all(&[COPY_OPCODE])?;
                    write_u64(&mut writer, *offset)?;
                    write_u64(&mut writer, *len)?;
                }
                Instruction::Literal(bytes) => {
                    writer.write_all(&[LITERAL_OPCODE])?;
                    write_u64(&mut writer, bytes.len() as u64)?;
                    writer.write_all(bytes)?;
                }
            }
        }
        writer.write_all(&[END_OPCODE])?;
        write_u64(&mut writer, self.target_len)?;
        writer.write_all(&self.target_digest)?;
        Ok(())
    }

    pub fn read_from<R: Read>(mut reader: R, limits: DecodeLimits) -> Result<Self> {
        let mut consumed = 0_u64;
        read_magic_bounded(
            &mut reader,
            DELTA_MAGIC,
            "delta",
            &mut consumed,
            limits.max_delta_bytes,
        )?;
        let version = read_u16_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
        if version != FORMAT_VERSION {
            return Err(Error::UnsupportedVersion(version));
        }
        let flags = read_u16_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
        if flags != 0 {
            return Err(Error::Corrupt("unsupported delta flags".into()));
        }
        let basis_len = read_u64_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
        if basis_len > limits.max_basis_bytes {
            return Err(Error::LimitExceeded("basis bytes"));
        }
        let basis_digest = read_digest_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
        let mut instructions = Vec::new();
        let mut output_len = 0_u64;
        loop {
            let opcode = read_u8_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
            if opcode == END_OPCODE {
                break;
            }
            if instructions.len() as u64 >= limits.max_instructions {
                return Err(Error::LimitExceeded("instruction count"));
            }
            match opcode {
                COPY_OPCODE => {
                    let offset =
                        read_u64_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
                    let len = read_u64_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
                    let end = offset
                        .checked_add(len)
                        .ok_or_else(|| Error::Corrupt("copy range overflow".into()))?;
                    if len == 0 || end > basis_len {
                        return Err(Error::Corrupt("copy range is outside the basis".into()));
                    }
                    output_len = checked_output_len(output_len, len, limits.max_target_bytes)?;
                    instructions.try_reserve(1).map_err(|_| Error::Allocation)?;
                    instructions.push(Instruction::Copy { offset, len });
                }
                LITERAL_OPCODE => {
                    let len_u64 =
                        read_u64_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
                    if len_u64 == 0 || len_u64 > limits.max_literal_bytes {
                        return Err(Error::LimitExceeded("literal bytes"));
                    }
                    let len = usize::try_from(len_u64)
                        .map_err(|_| Error::LimitExceeded("literal bytes"))?;
                    let new_consumed = consumed
                        .checked_add(len_u64)
                        .ok_or(Error::LimitExceeded("delta bytes"))?;
                    if new_consumed > limits.max_delta_bytes {
                        return Err(Error::LimitExceeded("delta bytes"));
                    }
                    output_len = checked_output_len(output_len, len_u64, limits.max_target_bytes)?;
                    let mut bytes = Vec::new();
                    bytes
                        .try_reserve_exact(len)
                        .map_err(|_| Error::Allocation)?;
                    bytes.resize(len, 0);
                    reader.read_exact(&mut bytes)?;
                    consumed = new_consumed;
                    instructions.try_reserve(1).map_err(|_| Error::Allocation)?;
                    instructions.push(Instruction::Literal(bytes));
                }
                _ => {
                    return Err(Error::Corrupt(format!(
                        "unknown instruction opcode {opcode}"
                    )))
                }
            }
        }
        let target_len = read_u64_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
        let target_digest =
            read_digest_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
        if target_len != output_len {
            return Err(Error::Corrupt(
                "target length does not match instructions".into(),
            ));
        }
        if target_len > limits.max_target_bytes {
            return Err(Error::LimitExceeded("target bytes"));
        }
        ensure_eof_bounded(&mut reader, &mut consumed, limits.max_delta_bytes)?;
        Ok(Self {
            basis_len,
            basis_digest,
            target_len,
            target_digest,
            instructions,
        })
    }

    /// Apply into a caller-provided writer. The basis is hashed before any
    /// output is emitted; the final target digest is checked before success.
    pub fn apply<R: Read + Seek, W: Write>(
        &self,
        basis: &mut R,
        mut output: W,
    ) -> Result<ApplyStats> {
        verify_basis(basis, self.basis_len, &self.basis_digest)?;
        basis.seek(SeekFrom::Start(0))?;
        let mut output_hash = Sha256::new();
        let mut output_len = 0_u64;
        let mut buffer = [0_u8; IO_BUFFER_SIZE];
        for instruction in &self.instructions {
            match instruction {
                Instruction::Copy { offset, len } => {
                    let end = offset
                        .checked_add(*len)
                        .ok_or_else(|| Error::Corrupt("copy range overflow".into()))?;
                    if *len == 0 || end > self.basis_len {
                        return Err(Error::Corrupt("copy range is outside the basis".into()));
                    }
                    basis.seek(SeekFrom::Start(*offset))?;
                    let mut remaining = *len;
                    while remaining > 0 {
                        let take = remaining.min(buffer.len() as u64) as usize;
                        basis.read_exact(&mut buffer[..take])?;
                        output.write_all(&buffer[..take])?;
                        output_hash.update(&buffer[..take]);
                        output_len = output_len
                            .checked_add(take as u64)
                            .ok_or(Error::LimitExceeded("target bytes"))?;
                        remaining -= take as u64;
                    }
                }
                Instruction::Literal(bytes) => {
                    output.write_all(bytes)?;
                    output_hash.update(bytes);
                    output_len = output_len
                        .checked_add(bytes.len() as u64)
                        .ok_or(Error::LimitExceeded("target bytes"))?;
                }
            }
        }
        let digest: [u8; 32] = output_hash.finalize().into();
        if output_len != self.target_len {
            return Err(Error::Corrupt("applied target length mismatch".into()));
        }
        if digest != self.target_digest {
            return Err(Error::DigestMismatch("target"));
        }
        Ok(ApplyStats {
            output_bytes: output_len,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DecodeLimits {
    pub max_delta_bytes: u64,
    pub max_basis_bytes: u64,
    pub max_target_bytes: u64,
    pub max_literal_bytes: u64,
    pub max_instructions: u64,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_delta_bytes: 1024 * 1024 * 1024,
            max_basis_bytes: 16 * 1024 * 1024 * 1024,
            max_target_bytes: 16 * 1024 * 1024 * 1024,
            max_literal_bytes: 1024 * 1024 * 1024,
            max_instructions: 10_000_000,
        }
    }
}

/// Decode, verify, and atomically publish a target beside `output_path`.
pub fn apply_delta_atomic<B: AsRef<Path>, D: AsRef<Path>, O: AsRef<Path>>(
    basis_path: B,
    delta_path: D,
    output_path: O,
    limits: DecodeLimits,
) -> Result<ApplyStats> {
    let basis_path = basis_path.as_ref();
    let delta_path = delta_path.as_ref();
    let output_path = output_path.as_ref();
    let delta_file = File::open(delta_path)?;
    let delta = Delta::read_from(delta_file, limits)?;
    let mut basis = File::open(basis_path)?;
    let (temp_path, mut temp_file) = create_temp_sibling(output_path)?;
    let operation = (|| {
        let stats = delta.apply(&mut basis, &mut temp_file)?;
        temp_file.flush()?;
        temp_file.sync_all()?;
        Ok::<ApplyStats, Error>(stats)
    })();
    let stats = match operation {
        Ok(stats) => stats,
        Err(error) => {
            drop(temp_file);
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
    };
    drop(temp_file);
    if let Err(error) = fs::rename(&temp_path, output_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(Error::Io(error));
    }
    if let Some(parent) = output_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(stats)
}

fn create_temp_sibling(output: &Path) -> Result<(PathBuf, File)> {
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = output
        .file_name()
        .ok_or_else(|| Error::InvalidInput("output path must name a file".into()))?;
    for _ in 0..128 {
        let mut temp_name = name.to_os_string();
        temp_name.push(format!(
            ".rdsync-{}-{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let path = parent.join(temp_name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(Error::Io(error)),
        }
    }
    Err(Error::InvalidInput(
        "could not allocate a unique temporary output".into(),
    ))
}

fn verify_basis<R: Read + Seek>(
    basis: &mut R,
    expected_len: u64,
    expected_digest: &[u8; 32],
) -> Result<()> {
    basis.seek(SeekFrom::Start(0))?;
    let mut remaining = expected_len;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; IO_BUFFER_SIZE];
    while remaining > 0 {
        let take = remaining.min(buffer.len() as u64) as usize;
        basis.read_exact(&mut buffer[..take])?;
        hash.update(&buffer[..take]);
        remaining -= take as u64;
    }
    let mut extra = [0_u8; 1];
    if basis.read(&mut extra)? != 0 {
        return Err(Error::InvalidInput(
            "basis length differs from delta".into(),
        ));
    }
    let actual: [u8; 32] = hash.finalize().into();
    if &actual != expected_digest {
        return Err(Error::DigestMismatch("basis"));
    }
    basis.seek(SeekFrom::Start(0))?;
    Ok(())
}

fn find_match(
    signature: &Signature,
    weak: u32,
    bytes: &[u8],
    len: u32,
    stats: &mut MatchStats,
) -> Option<u64> {
    stats.weak_checks += 1;
    let start = signature.blocks.partition_point(|block| block.weak < weak);
    let mut index = start;
    let mut had_weak_match = false;
    let mut candidate_digest = None;
    let mut matched = None;
    while let Some(block) = signature.blocks.get(index) {
        if block.weak != weak {
            break;
        }
        if block.len == len {
            had_weak_match = true;
            stats.weak_hits += 1;
            let digest = *candidate_digest.get_or_insert_with(|| {
                stats.strong_hashes += 1;
                sha256(bytes)
            });
            if block.strong == digest {
                matched = Some(block.offset);
                break;
            }
        }
        index += 1;
    }
    if matched.is_some() {
        return matched;
    }
    if had_weak_match {
        stats.weak_collisions += 1;
    }
    None
}

fn push_copy(instructions: &mut Vec<Instruction>, offset: u64, len: u64) -> Result<()> {
    if let Some(Instruction::Copy {
        offset: prev_offset,
        len: prev_len,
    }) = instructions.last_mut()
    {
        if prev_offset.checked_add(*prev_len) == Some(offset) {
            *prev_len = prev_len
                .checked_add(len)
                .ok_or(Error::LimitExceeded("copy length"))?;
            return Ok(());
        }
    }
    instructions.try_reserve(1).map_err(|_| Error::Allocation)?;
    instructions.push(Instruction::Copy { offset, len });
    Ok(())
}

fn push_literal_byte(instructions: &mut Vec<Instruction>, byte: u8) -> Result<()> {
    if let Some(Instruction::Literal(bytes)) = instructions.last_mut() {
        bytes.try_reserve(1).map_err(|_| Error::Allocation)?;
        bytes.push(byte);
    } else {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(1).map_err(|_| Error::Allocation)?;
        bytes.push(byte);
        instructions.try_reserve(1).map_err(|_| Error::Allocation)?;
        instructions.push(Instruction::Literal(bytes));
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct RollingChecksum {
    len: u32,
    a: u32,
    b: u32,
}

impl RollingChecksum {
    fn new(bytes: &[u8]) -> Self {
        let mut a = 0_u64;
        let mut b = 0_u64;
        let len = bytes.len() as u64;
        for (index, byte) in bytes.iter().enumerate() {
            let value = u64::from(*byte);
            a = (a + value) & 0xffff;
            b = (b + (len - index as u64) * value) & 0xffff;
        }
        Self {
            len: len as u32,
            a: a as u32,
            b: b as u32,
        }
    }

    fn value(self) -> u32 {
        (self.b << 16) | self.a
    }

    fn roll(&mut self, outgoing: u8, incoming: u8) {
        let mask = 0xffff_i64;
        let next_a = (i64::from(self.a) - i64::from(outgoing) + i64::from(incoming)) & mask;
        let next_b =
            (i64::from(self.b) - i64::from(self.len) * i64::from(outgoing) + next_a) & mask;
        self.a = next_a as u32;
        self.b = next_b as u32;
    }
}

fn advance_rolling(rolling: &mut Option<RollingChecksum>, target: &[u8], pos: usize, len: usize) {
    if pos + len < target.len() {
        if let Some(checksum) = rolling {
            checksum.roll(target[pos], target[pos + len]);
        }
    } else {
        *rolling = None;
    }
}

fn weak_checksum(bytes: &[u8]) -> u32 {
    RollingChecksum::new(bytes).value()
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn fill_block<R: Read>(reader: &mut R, block: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < block.len() {
        match reader.read(&mut block[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Error::Io(error)),
        }
    }
    Ok(filled)
}

fn checked_output_len(current: u64, amount: u64, limit: u64) -> Result<u64> {
    let total = current
        .checked_add(amount)
        .ok_or(Error::LimitExceeded("target bytes"))?;
    if total > limit {
        return Err(Error::LimitExceeded("target bytes"));
    }
    Ok(total)
}

fn read_magic<R: Read>(reader: &mut R, magic: &[u8; 4], name: &str) -> Result<()> {
    let mut got = [0_u8; 4];
    reader.read_exact(&mut got)?;
    if &got != magic {
        return Err(Error::Corrupt(format!("invalid {name} magic")));
    }
    Ok(())
}

fn read_version<R: Read>(reader: &mut R) -> Result<()> {
    let version = read_u16(reader)?;
    if version != FORMAT_VERSION {
        return Err(Error::UnsupportedVersion(version));
    }
    Ok(())
}

fn ensure_eof<R: Read>(reader: &mut R, name: &str) -> Result<()> {
    let mut byte = [0_u8; 1];
    if reader.read(&mut byte)? != 0 {
        return Err(Error::Corrupt(format!("trailing bytes after {name}")));
    }
    Ok(())
}

fn read_digest<R: Read>(reader: &mut R) -> Result<[u8; 32]> {
    let mut digest = [0_u8; 32];
    reader.read_exact(&mut digest)?;
    Ok(digest)
}

fn read_u8_bounded<R: Read>(reader: &mut R, consumed: &mut u64, max: u64) -> Result<u8> {
    let mut bytes = [0_u8; 1];
    read_exact_bounded(reader, &mut bytes, consumed, max)?;
    Ok(bytes[0])
}

fn read_u16_bounded<R: Read>(reader: &mut R, consumed: &mut u64, max: u64) -> Result<u16> {
    let mut bytes = [0_u8; 2];
    read_exact_bounded(reader, &mut bytes, consumed, max)?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u64_bounded<R: Read>(reader: &mut R, consumed: &mut u64, max: u64) -> Result<u64> {
    let mut bytes = [0_u8; 8];
    read_exact_bounded(reader, &mut bytes, consumed, max)?;
    Ok(u64::from_le_bytes(bytes))
}

fn read_digest_bounded<R: Read>(reader: &mut R, consumed: &mut u64, max: u64) -> Result<[u8; 32]> {
    let mut digest = [0_u8; 32];
    read_exact_bounded(reader, &mut digest, consumed, max)?;
    Ok(digest)
}

fn read_magic_bounded<R: Read>(
    reader: &mut R,
    magic: &[u8; 4],
    name: &str,
    consumed: &mut u64,
    max: u64,
) -> Result<()> {
    let mut got = [0_u8; 4];
    read_exact_bounded(reader, &mut got, consumed, max)?;
    if &got != magic {
        return Err(Error::Corrupt(format!("invalid {name} magic")));
    }
    Ok(())
}

fn read_exact_bounded<R: Read>(
    reader: &mut R,
    bytes: &mut [u8],
    consumed: &mut u64,
    max: u64,
) -> Result<()> {
    let next = consumed
        .checked_add(bytes.len() as u64)
        .ok_or(Error::LimitExceeded("delta bytes"))?;
    if next > max {
        return Err(Error::LimitExceeded("delta bytes"));
    }
    reader.read_exact(bytes)?;
    *consumed = next;
    Ok(())
}

fn ensure_eof_bounded<R: Read>(reader: &mut R, consumed: &mut u64, max: u64) -> Result<()> {
    let mut byte = [0_u8; 1];
    if reader.read(&mut byte)? != 0 {
        if consumed.saturating_add(1) > max {
            return Err(Error::LimitExceeded("delta bytes"));
        }
        return Err(Error::Corrupt("trailing bytes after delta".into()));
    }
    Ok(())
}

fn read_u16<R: Read>(reader: &mut R) -> Result<u16> {
    let mut bytes = [0; 2];
    reader.read_exact(&mut bytes)?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64<R: Read>(reader: &mut R) -> Result<u64> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn write_u16<W: Write>(writer: &mut W, value: u16) -> Result<()> {
    writer.write_all(&value.to_le_bytes())?;
    Ok(())
}

fn write_u32<W: Write>(writer: &mut W, value: u32) -> Result<()> {
    writer.write_all(&value.to_le_bytes())?;
    Ok(())
}

fn write_u64<W: Write>(writer: &mut W, value: u64) -> Result<()> {
    writer.write_all(&value.to_le_bytes())?;
    Ok(())
}
