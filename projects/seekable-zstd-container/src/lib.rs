use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    sync::Arc,
};

const SKIPPABLE_MAGIC: u32 = 0x184D2A5E;
const SEEKABLE_MAGIC: u32 = 0x8F92EAB1;
const FOOTER_SIZE: u64 = 9;
const INDEX_HEADER_SIZE: u64 = 8;
const CHECKSUM_FLAG: u8 = 0x80;
pub const MAX_FRAME_SIZE: usize = 64 * 1024 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRecord {
    pub compressed_size: u32,
    pub decompressed_size: u32,
    pub checksum: Option<u32>,
    pub compressed_offset: u64,
    pub decompressed_offset: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeekIndex {
    pub frames: Vec<FrameRecord>,
    pub total_decompressed_size: u64,
    pub data_size: u64,
    pub has_checksums: bool,
}

#[derive(Clone, Debug)]
pub struct WriterOptions {
    pub frame_size: usize,
    pub compression_level: i32,
    pub checksums: bool,
    pub max_frame_count: usize,
}

impl Default for WriterOptions {
    fn default() -> Self {
        Self {
            frame_size: 1024 * 1024,
            compression_level: 3,
            checksums: false,
            max_frame_count: 1_000_000,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteStats {
    pub input_bytes: u64,
    pub container_bytes: u64,
    pub frame_count: u32,
}

#[derive(Clone, Debug)]
pub struct ReaderOptions {
    pub max_decompressed_frame_size: usize,
    pub max_compressed_frame_size: u64,
    pub max_frame_count: usize,
    pub max_range_bytes: usize,
    pub cache_frames: usize,
}

impl Default for ReaderOptions {
    fn default() -> Self {
        Self {
            max_decompressed_frame_size: 64 * 1024 * 1024,
            max_compressed_frame_size: 65 * 1024 * 1024,
            max_frame_count: 1_000_000,
            max_range_bytes: 64 * 1024 * 1024,
            cache_frames: 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadStats {
    pub compressed_bytes_read: u64,
    pub decompressed_bytes_produced: u64,
    pub frames_decoded: u64,
    pub cache_hits: u64,
}

/// Serializes the standard seekable-format skippable frame index.
pub fn encode_seek_table(frames: &[FrameRecord], checksums: bool) -> io::Result<Vec<u8>> {
    let count =
        u32::try_from(frames.len()).map_err(|_| invalid_input("too many frames for seek table"))?;
    if frames.is_empty() {
        return Err(invalid_input("seek table must contain at least one frame"));
    }
    let entry_size = if checksums { 12u64 } else { 8u64 };
    let payload_capacity = u64::from(count)
        .checked_mul(entry_size)
        .and_then(|size| size.checked_add(FOOTER_SIZE))
        .ok_or_else(|| invalid_input("seek table payload size overflow"))?;
    if payload_capacity > u64::from(u32::MAX) {
        return Err(invalid_input(
            "seek table exceeds skippable-frame size limit",
        ));
    }
    let payload_capacity = usize::try_from(payload_capacity)
        .map_err(|_| invalid_input("seek table payload does not fit address space"))?;
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(payload_capacity)
        .map_err(|_| invalid_input("seek table allocation failed"))?;
    for frame in frames {
        if frame.compressed_size == 0 {
            return Err(invalid_input("compressed frame size must be positive"));
        }
        if checksums != frame.checksum.is_some() {
            return Err(invalid_input(
                "frame checksum presence does not match table mode",
            ));
        }
        payload.extend_from_slice(&frame.compressed_size.to_le_bytes());
        payload.extend_from_slice(&frame.decompressed_size.to_le_bytes());
        if let Some(checksum) = frame.checksum {
            payload.extend_from_slice(&checksum.to_le_bytes());
        }
    }
    payload.extend_from_slice(&count.to_le_bytes());
    payload.push(if checksums { CHECKSUM_FLAG } else { 0 });
    payload.extend_from_slice(&SEEKABLE_MAGIC.to_le_bytes());

    let payload_size = u32::try_from(payload.len())
        .map_err(|_| invalid_input("seek table exceeds skippable-frame size limit"))?;
    let out_size = payload
        .len()
        .checked_add(INDEX_HEADER_SIZE as usize)
        .ok_or_else(|| invalid_input("seek table size overflow"))?;
    let mut out = Vec::new();
    out.try_reserve_exact(out_size)
        .map_err(|_| invalid_input("seek table allocation failed"))?;
    out.extend_from_slice(&SKIPPABLE_MAGIC.to_le_bytes());
    out.extend_from_slice(&payload_size.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Parses the final seek table and validates its layout against the container size.
pub fn parse_seek_table<R: Read + Seek>(
    input: &mut R,
    options: &ReaderOptions,
) -> io::Result<SeekIndex> {
    if options.max_frame_count == 0 {
        return Err(invalid_input("max_frame_count must be positive"));
    }
    let file_size = input.seek(SeekFrom::End(0))?;
    if file_size < INDEX_HEADER_SIZE + FOOTER_SIZE + 8 {
        return Err(invalid_data(
            "container is too short to contain a frame and seek table",
        ));
    }
    let footer_pos = file_size
        .checked_sub(FOOTER_SIZE)
        .ok_or_else(|| invalid_data("truncated seek table footer"))?;
    input.seek(SeekFrom::Start(footer_pos))?;
    let mut footer = [0u8; FOOTER_SIZE as usize];
    input.read_exact(&mut footer)?;
    let count = u32::from_le_bytes(footer[0..4].try_into().expect("fixed footer"));
    let descriptor = footer[4];
    if descriptor & !CHECKSUM_FLAG != 0 {
        return Err(invalid_data("seek table descriptor has reserved bits set"));
    }
    let has_checksums = descriptor & CHECKSUM_FLAG != 0;
    if u32::from_le_bytes(footer[5..9].try_into().expect("fixed footer")) != SEEKABLE_MAGIC {
        return Err(invalid_data("invalid seek table footer magic"));
    }
    let count_usize =
        usize::try_from(count).map_err(|_| invalid_data("frame count is too large"))?;
    if count_usize == 0 || count_usize > options.max_frame_count {
        return Err(invalid_data(
            "seek table frame count is outside configured limits",
        ));
    }
    let entry_size = if has_checksums { 12u64 } else { 8u64 };
    let entries_size = u64::from(count)
        .checked_mul(entry_size)
        .ok_or_else(|| invalid_data("seek table entry size overflow"))?;
    let payload_size = entries_size
        .checked_add(FOOTER_SIZE)
        .ok_or_else(|| invalid_data("seek table payload size overflow"))?;
    if payload_size > u64::from(u32::MAX) {
        return Err(invalid_data("seek table payload exceeds format limit"));
    }
    let index_start = file_size
        .checked_sub(INDEX_HEADER_SIZE + payload_size)
        .ok_or_else(|| invalid_data("truncated seek table"))?;
    input.seek(SeekFrom::Start(index_start))?;
    let mut header = [0u8; INDEX_HEADER_SIZE as usize];
    input.read_exact(&mut header)?;
    if u32::from_le_bytes(header[0..4].try_into().expect("fixed header")) != SKIPPABLE_MAGIC {
        return Err(invalid_data("invalid seek table skippable-frame magic"));
    }
    if u32::from_le_bytes(header[4..8].try_into().expect("fixed header")) as u64 != payload_size {
        return Err(invalid_data(
            "seek table payload length does not match footer",
        ));
    }

    let mut frames = Vec::new();
    frames
        .try_reserve_exact(count_usize)
        .map_err(|_| invalid_data("seek table allocation failed"))?;
    let mut compressed_offset = 0u64;
    let mut decompressed_offset = 0u64;
    let mut total_decompressed_size = 0u64;
    for _ in 0..count_usize {
        let mut entry = [0u8; 12];
        input.read_exact(&mut entry[..entry_size as usize])?;
        let compressed_size = u32::from_le_bytes(entry[0..4].try_into().expect("fixed entry"));
        let decompressed_size = u32::from_le_bytes(entry[4..8].try_into().expect("fixed entry"));
        if compressed_size == 0 {
            return Err(invalid_data(
                "seek table contains an empty compressed frame",
            ));
        }
        if u64::from(compressed_size) > options.max_compressed_frame_size {
            return Err(invalid_data("compressed frame exceeds configured limit"));
        }
        if u64::from(decompressed_size) > options.max_decompressed_frame_size as u64 {
            return Err(invalid_data("decompressed frame exceeds configured limit"));
        }
        let checksum = if has_checksums {
            Some(u32::from_le_bytes(
                entry[8..12].try_into().expect("fixed checksum"),
            ))
        } else {
            None
        };
        let frame_compressed_offset = compressed_offset;
        let frame_decompressed_offset = decompressed_offset;
        compressed_offset = compressed_offset
            .checked_add(u64::from(compressed_size))
            .ok_or_else(|| invalid_data("compressed offset overflow"))?;
        total_decompressed_size = total_decompressed_size
            .checked_add(u64::from(decompressed_size))
            .ok_or_else(|| invalid_data("decompressed size overflow"))?;
        decompressed_offset = decompressed_offset
            .checked_add(u64::from(decompressed_size))
            .ok_or_else(|| invalid_data("decompressed offset overflow"))?;
        frames.push(FrameRecord {
            compressed_size,
            decompressed_size,
            checksum,
            compressed_offset: frame_compressed_offset,
            decompressed_offset: frame_decompressed_offset,
        });
    }
    if frames.len() > 1 && frames.iter().any(|frame| frame.decompressed_size == 0) {
        return Err(invalid_data(
            "empty frames are only valid for an empty container",
        ));
    }
    if compressed_offset != index_start {
        return Err(invalid_data(
            "frame sizes do not end exactly at the seek table",
        ));
    }
    Ok(SeekIndex {
        frames,
        total_decompressed_size,
        data_size: index_start,
        has_checksums,
    })
}

/// Writes independent frames followed by a validated seek table.
pub fn write_container<R: Read, W: Write>(
    input: &mut R,
    output: &mut W,
    options: &WriterOptions,
) -> io::Result<WriteStats> {
    if options.frame_size == 0 || options.frame_size > MAX_FRAME_SIZE {
        return Err(invalid_input("frame size must be between 1 and 64 MiB"));
    }
    if options.max_frame_count == 0 {
        return Err(invalid_input("max_frame_count must be positive"));
    }
    let mut stats = WriteStats::default();
    let mut frames = Vec::new();
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(options.frame_size)
        .map_err(|_| invalid_input("frame buffer allocation failed"))?;
    buffer.resize(options.frame_size, 0);
    loop {
        let mut filled = 0usize;
        while filled < buffer.len() {
            let read = input.read(&mut buffer[filled..])?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        if filled == 0 && !frames.is_empty() {
            break;
        }
        if frames.len() >= options.max_frame_count {
            return Err(invalid_input("writer frame count exceeds configured limit"));
        }
        let raw = &buffer[..filled];
        let compressed = zstd::bulk::compress(raw, options.compression_level)?;
        let compressed_size = u32::try_from(compressed.len())
            .map_err(|_| invalid_input("compressed frame exceeds format size limit"))?;
        let decompressed_size = u32::try_from(raw.len())
            .map_err(|_| invalid_input("frame exceeds format size limit"))?;
        output.write_all(&compressed)?;
        let checksum = options.checksums.then(|| xxh64(raw, 0) as u32);
        frames
            .try_reserve(1)
            .map_err(|_| invalid_input("frame index allocation failed"))?;
        frames.push(FrameRecord {
            compressed_size,
            decompressed_size,
            checksum,
            compressed_offset: stats.container_bytes,
            decompressed_offset: stats.input_bytes,
        });
        stats.input_bytes = stats
            .input_bytes
            .checked_add(raw.len() as u64)
            .ok_or_else(|| invalid_input("input size overflow"))?;
        stats.container_bytes = stats
            .container_bytes
            .checked_add(u64::from(compressed_size))
            .ok_or_else(|| invalid_input("container size overflow"))?;
        if filled < buffer.len() {
            break;
        }
    }
    let table = encode_seek_table(&frames, options.checksums)?;
    output.write_all(&table)?;
    stats.container_bytes = stats
        .container_bytes
        .checked_add(table.len() as u64)
        .ok_or_else(|| invalid_input("container size overflow"))?;
    stats.frame_count = frames.len() as u32;
    Ok(stats)
}

/// Publishes a complete container through a sibling temporary file and atomic rename.
pub fn pack_file_atomic(
    input: &Path,
    output: &Path,
    options: &WriterOptions,
) -> io::Result<WriteStats> {
    let mut source = File::open(input)?;
    publish_atomic(output, |file| write_container(&mut source, file, options))
}

pub fn publish_atomic<T>(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<T>,
) -> io::Result<T> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| invalid_input("output path must name a file"))?;
    let mut temp_output = None;
    let mut file = None;
    for _ in 0..100 {
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".{}.{}.{}.tmp",
            name.to_string_lossy(),
            std::process::id(),
            sequence
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(created) => {
                file = Some(created);
                temp_output = Some(TempOutput {
                    path: candidate,
                    published: false,
                });
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let mut temp_output = temp_output.expect("created file has a temporary path");
    let mut file = file.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create unique temporary output",
        )
    })?;
    let result = write(&mut file)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp_output.path, path)?;
    temp_output.published = true;
    File::open(parent)?.sync_all()?;
    Ok(result)
}

struct TempOutput {
    path: PathBuf,
    published: bool,
}

impl Drop for TempOutput {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub struct SeekableReader<R> {
    input: R,
    index: SeekIndex,
    options: ReaderOptions,
    cache: HashMap<usize, Arc<Vec<u8>>>,
    lru: VecDeque<usize>,
    stats: ReadStats,
}

impl<R: Read + Seek> SeekableReader<R> {
    pub fn new(mut input: R, options: ReaderOptions) -> io::Result<Self> {
        if options.max_range_bytes == 0 {
            return Err(invalid_input("max_range_bytes must be positive"));
        }
        let index = parse_seek_table(&mut input, &options)?;
        Ok(Self {
            input,
            index,
            options,
            cache: HashMap::new(),
            lru: VecDeque::new(),
            stats: ReadStats::default(),
        })
    }

    pub fn index(&self) -> &SeekIndex {
        &self.index
    }

    pub fn stats(&self) -> ReadStats {
        self.stats
    }

    pub fn read_range(&mut self, offset: u64, length: usize) -> io::Result<Vec<u8>> {
        if length > self.options.max_range_bytes {
            return Err(invalid_input("requested range exceeds configured limit"));
        }
        let length_u64 =
            u64::try_from(length).map_err(|_| invalid_input("range length is too large"))?;
        let end = offset
            .checked_add(length_u64)
            .ok_or_else(|| invalid_input("range end overflow"))?;
        if offset > self.index.total_decompressed_size || end > self.index.total_decompressed_size {
            return Err(invalid_input(
                "requested range is outside the uncompressed data",
            ));
        }
        if length == 0 {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(length)
            .map_err(|_| invalid_input("range output allocation failed"))?;
        let mut cursor = offset;
        while cursor < end {
            let frame_index = self.index.frames.partition_point(|frame| {
                frame.decompressed_offset + u64::from(frame.decompressed_size) <= cursor
            });
            let frame = self
                .index
                .frames
                .get(frame_index)
                .copied()
                .ok_or_else(|| invalid_data("seek table does not cover requested range"))?;
            let data = self.load_frame(frame_index)?;
            let within = usize::try_from(cursor - frame.decompressed_offset)
                .map_err(|_| invalid_data("frame offset does not fit address space"))?;
            let frame_end = frame
                .decompressed_offset
                .checked_add(u64::from(frame.decompressed_size))
                .ok_or_else(|| invalid_data("frame end overflow"))?;
            let copy_end = end.min(frame_end);
            let count = usize::try_from(copy_end - cursor)
                .map_err(|_| invalid_data("range span does not fit address space"))?;
            output.extend_from_slice(&data[within..within + count]);
            cursor = copy_end;
        }
        Ok(output)
    }

    pub fn verify_all(&mut self) -> io::Result<()> {
        for frame_index in 0..self.index.frames.len() {
            self.load_frame(frame_index)?;
        }
        Ok(())
    }

    fn load_frame(&mut self, frame_index: usize) -> io::Result<Arc<Vec<u8>>> {
        if let Some(frame) = self.cache.get(&frame_index).cloned() {
            self.lru.retain(|entry| *entry != frame_index);
            self.lru.push_back(frame_index);
            self.stats.cache_hits = self
                .stats
                .cache_hits
                .checked_add(1)
                .ok_or_else(|| invalid_data("cache-hit statistic overflow"))?;
            return Ok(frame);
        }
        let frame = self.index.frames[frame_index];
        let compressed_len = usize::try_from(frame.compressed_size)
            .map_err(|_| invalid_data("compressed frame does not fit address space"))?;
        let mut compressed = Vec::new();
        compressed
            .try_reserve_exact(compressed_len)
            .map_err(|_| invalid_data("compressed frame allocation failed"))?;
        compressed.resize(compressed_len, 0);
        self.input.seek(SeekFrom::Start(frame.compressed_offset))?;
        self.input.read_exact(&mut compressed)?;
        self.stats.compressed_bytes_read = self
            .stats
            .compressed_bytes_read
            .checked_add(u64::from(frame.compressed_size))
            .ok_or_else(|| invalid_data("compressed-byte statistic overflow"))?;
        let encoded_len = zstd::zstd_safe::find_frame_compressed_size(&compressed)
            .map_err(|_| invalid_data("invalid or truncated Zstandard frame"))?;
        if encoded_len != compressed.len() {
            return Err(invalid_data(
                "seek table frame size includes trailing or concatenated data",
            ));
        }
        let expected_size = usize::try_from(frame.decompressed_size)
            .map_err(|_| invalid_data("decompressed frame does not fit address space"))?;
        let decoded = zstd::bulk::decompress(&compressed, expected_size).map_err(|error| {
            invalid_data(&format!("Zstandard frame decompression failed: {error}"))
        })?;
        if decoded.len() != expected_size {
            return Err(invalid_data("decompressed size does not match seek table"));
        }
        if let Some(expected_checksum) = frame.checksum {
            if xxh64(&decoded, 0) as u32 != expected_checksum {
                return Err(invalid_data("seek table frame checksum mismatch"));
            }
        }
        self.stats.decompressed_bytes_produced = self
            .stats
            .decompressed_bytes_produced
            .checked_add(decoded.len() as u64)
            .ok_or_else(|| invalid_data("decompressed-byte statistic overflow"))?;
        self.stats.frames_decoded = self
            .stats
            .frames_decoded
            .checked_add(1)
            .ok_or_else(|| invalid_data("decoded-frame statistic overflow"))?;
        let decoded = Arc::new(decoded);
        if self.options.cache_frames > 0 {
            self.cache.insert(frame_index, Arc::clone(&decoded));
            self.lru.push_back(frame_index);
            while self.cache.len() > self.options.cache_frames {
                if let Some(evicted) = self.lru.pop_front() {
                    self.cache.remove(&evicted);
                }
            }
        }
        Ok(decoded)
    }
}

pub fn open_file(path: &Path, options: ReaderOptions) -> io::Result<SeekableReader<File>> {
    SeekableReader::new(File::open(path)?, options)
}

pub fn open_bytes(
    data: Vec<u8>,
    options: ReaderOptions,
) -> io::Result<SeekableReader<Cursor<Vec<u8>>>> {
    SeekableReader::new(Cursor::new(data), options)
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

// XXH64 is used by the seekable-format checksum field (low 32 bits, seed zero).
fn xxh64(input: &[u8], seed: u64) -> u64 {
    const PRIME1: u64 = 11_400_714_785_074_694_791;
    const PRIME2: u64 = 14_029_467_366_897_019_727;
    const PRIME3: u64 = 1_609_587_929_392_839_161;
    const PRIME4: u64 = 9_650_029_242_287_828_579;
    const PRIME5: u64 = 2_870_177_450_012_600_261;

    fn round(accumulator: u64, lane: u64) -> u64 {
        const PRIME1: u64 = 11_400_714_785_074_694_791;
        const PRIME2: u64 = 14_029_467_366_897_019_727;
        accumulator
            .wrapping_add(lane.wrapping_mul(PRIME2))
            .rotate_left(31)
            .wrapping_mul(PRIME1)
    }

    fn merge_round(accumulator: u64, lane: u64) -> u64 {
        const PRIME1: u64 = 11_400_714_785_074_694_791;
        const PRIME4: u64 = 9_650_029_242_287_828_579;
        (accumulator ^ round(0, lane))
            .wrapping_mul(PRIME1)
            .wrapping_add(PRIME4)
    }

    let mut cursor = 0usize;
    let mut hash;
    if input.len() >= 32 {
        let mut v1 = seed.wrapping_add(PRIME1).wrapping_add(PRIME2);
        let mut v2 = seed.wrapping_add(PRIME2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(PRIME1);
        while cursor <= input.len() - 32 {
            v1 = round(
                v1,
                u64::from_le_bytes(input[cursor..cursor + 8].try_into().unwrap()),
            );
            v2 = round(
                v2,
                u64::from_le_bytes(input[cursor + 8..cursor + 16].try_into().unwrap()),
            );
            v3 = round(
                v3,
                u64::from_le_bytes(input[cursor + 16..cursor + 24].try_into().unwrap()),
            );
            v4 = round(
                v4,
                u64::from_le_bytes(input[cursor + 24..cursor + 32].try_into().unwrap()),
            );
            cursor += 32;
        }
        hash = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        hash = merge_round(hash, v1);
        hash = merge_round(hash, v2);
        hash = merge_round(hash, v3);
        hash = merge_round(hash, v4);
    } else {
        hash = seed.wrapping_add(PRIME5);
    }
    hash = hash.wrapping_add(input.len() as u64);
    while cursor + 8 <= input.len() {
        let lane = round(
            0,
            u64::from_le_bytes(input[cursor..cursor + 8].try_into().unwrap()),
        );
        hash = (hash ^ lane)
            .rotate_left(27)
            .wrapping_mul(PRIME1)
            .wrapping_add(PRIME4);
        cursor += 8;
    }
    if cursor + 4 <= input.len() {
        let lane = u32::from_le_bytes(input[cursor..cursor + 4].try_into().unwrap());
        hash = (hash ^ u64::from(lane).wrapping_mul(PRIME1))
            .rotate_left(23)
            .wrapping_mul(PRIME2)
            .wrapping_add(PRIME3);
        cursor += 4;
    }
    while cursor < input.len() {
        hash = (hash ^ u64::from(input[cursor]).wrapping_mul(PRIME5))
            .rotate_left(11)
            .wrapping_mul(PRIME1);
        cursor += 1;
    }
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(PRIME2);
    hash ^= hash >> 29;
    hash = hash.wrapping_mul(PRIME3);
    hash ^ (hash >> 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(checksums: bool) -> (Vec<u8>, Vec<u8>) {
        let data: Vec<u8> = (0..170_003)
            .map(|i| ((i * 31 + i / 7) % 251) as u8)
            .collect();
        let mut container = Vec::new();
        write_container(
            &mut Cursor::new(&data),
            &mut container,
            &WriterOptions {
                frame_size: 16 * 1024,
                checksums,
                ..WriterOptions::default()
            },
        )
        .unwrap();
        (data, container)
    }

    #[test]
    fn range_reads_cross_frames_and_cache_decoded_frames() {
        let (data, container) = fixture(true);
        let mut reader = open_bytes(container, ReaderOptions::default()).unwrap();
        let range = reader.read_range(16_377, 40_012).unwrap();
        assert_eq!(range, data[16_377..16_377 + 40_012]);
        let before = reader.stats();
        assert!(reader.read_range(16_380, 100).unwrap() == data[16_380..16_380 + 100]);
        let after = reader.stats();
        assert!(after.cache_hits > before.cache_hits);
        assert_eq!(
            after.decompressed_bytes_produced,
            before.decompressed_bytes_produced
        );
    }

    #[test]
    fn empty_input_round_trips_and_bad_indexes_are_rejected() {
        let mut empty = Vec::new();
        write_container(
            &mut Cursor::new(Vec::<u8>::new()),
            &mut empty,
            &WriterOptions::default(),
        )
        .unwrap();
        let mut reader = open_bytes(empty.clone(), ReaderOptions::default()).unwrap();
        assert_eq!(reader.index().total_decompressed_size, 0);
        assert_eq!(reader.read_range(0, 0).unwrap(), []);
        assert!(reader.read_range(0, 1).is_err());

        *empty.last_mut().unwrap() ^= 1;
        assert!(open_bytes(empty, ReaderOptions::default()).is_err());
    }

    #[test]
    fn frame_limits_and_ranges_are_checked_before_allocation() {
        let (data, container) = fixture(false);
        let options = ReaderOptions {
            max_decompressed_frame_size: 1024,
            ..ReaderOptions::default()
        };
        assert!(open_bytes(container.clone(), options).is_err());
        let mut reader = open_bytes(container, ReaderOptions::default()).unwrap();
        assert!(reader.read_range(u64::MAX, 1).is_err());
        assert!(reader.read_range(0, data.len() + 1).is_err());
        let limited = ReaderOptions {
            max_range_bytes: 1024,
            ..ReaderOptions::default()
        };
        let mut reader = open_bytes(fixture(false).1, limited).unwrap();
        assert!(reader.read_range(0, 1025).is_err());
    }

    #[test]
    fn xxhash64_matches_standard_vectors() {
        assert_eq!(xxh64(b"", 0), 0xef46_db37_51d8_e999);
        assert_eq!(xxh64(b"a", 0), 0xd24e_c4f1_a98c_6e5b);
        assert_eq!(xxh64(b"hello", 0), 0x26c7_827d_889f_6da3);
    }
}
