use serde::Serialize;
use std::io::{self, Read};

const HEADER_SIZE: usize = 32;
const FRAME_HEADER_SIZE: usize = 24;
const MAGIC_LE: u32 = 0x377f0682;
const MAGIC_BE: u32 = 0x377f0683;

#[derive(Debug, Clone, Serialize)]
pub struct WalHeader {
    pub magic: u32,
    pub format_version: u32,
    pub page_size: u32,
    pub checkpoint_sequence: u32,
    pub salt_1: u32,
    pub salt_2: u32,
    pub checksum_1: u32,
    pub checksum_2: u32,
    pub checksum_byte_order: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub header: WalHeader,
    pub frames_seen: u64,
    pub valid_frames: u64,
    pub latest_commit_frame: Option<u64>,
    pub committed_page_count: Option<u32>,
    pub frames_after_commit: u64,
    pub incomplete_tail_bytes: usize,
    pub commits: Vec<Commit>,
    pub frames: Vec<FrameDiagnostic>,
    pub page_versions: Vec<PageVersion>,
    pub valid_ranges: Vec<FrameRange>,
    pub corrupt_ranges: Vec<FrameRange>,
    pub incomplete_ranges: Vec<FrameRange>,
    pub diagnostics: Vec<Diagnostic>,
    pub file_bytes_read: u64,
    pub limits_reached: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PageVersion {
    pub page_number: u32,
    pub first_frame: u64,
    pub latest_frame: u64,
    pub committed_frame: Option<u64>,
    pub committed: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_frames: u64,
    pub max_diagnostics: usize,
    pub max_page_size: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: 1 << 30,
            max_frames: 1_000_000,
            max_diagnostics: 10_000,
            max_page_size: 65_536,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Commit {
    pub frame: u64,
    pub page_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameRange {
    pub first_frame: u64,
    pub last_frame: u64,
    pub start_offset: u64,
    pub end_offset: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameDiagnostic {
    pub frame: u64,
    pub offset: u64,
    pub page_number: Option<u32>,
    pub commit_page_count: Option<u32>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub kind: String,
    pub offset: u64,
    pub message: String,
}

#[derive(Debug)]
pub enum InspectError {
    Io(io::Error),
    TruncatedHeader { received: usize },
    InvalidHeader { offset: u64, message: String },
}

impl std::fmt::Display for InspectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::TruncatedHeader { received } => write!(
                f,
                "truncated WAL header at byte 0: expected 32 bytes, received {received}"
            ),
            Self::InvalidHeader { offset, message } => {
                write!(f, "invalid WAL header at byte {offset}: {message}")
            }
        }
    }
}

impl std::error::Error for InspectError {}

impl From<io::Error> for InspectError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Copy)]
enum ChecksumOrder {
    Little,
    Big,
}

impl ChecksumOrder {
    fn label(self) -> &'static str {
        match self {
            Self::Little => "little-endian",
            Self::Big => "big-endian",
        }
    }
    fn word(self, bytes: &[u8]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes(bytes.try_into().unwrap()),
            Self::Big => u32::from_be_bytes(bytes.try_into().unwrap()),
        }
    }
}

fn checksum(bytes: &[u8], mut s1: u32, mut s2: u32, order: ChecksumOrder) -> (u32, u32) {
    for pair in bytes.as_chunks::<8>().0 {
        let a = order.word(&pair[..4]);
        let b = order.word(&pair[4..]);
        s1 = s1.wrapping_add(a).wrapping_add(s2);
        s2 = s2.wrapping_add(b).wrapping_add(s1);
    }
    (s1, s2)
}

fn be(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().unwrap())
}

pub fn inspect<R: Read>(mut reader: R) -> Result<Analysis, InspectError> {
    inspect_with_limits(&mut reader, Limits::default())
}

pub fn inspect_with_limits<R: Read>(
    mut reader: R,
    limits: Limits,
) -> Result<Analysis, InspectError> {
    let mut header_bytes = [0u8; HEADER_SIZE];
    let mut got = 0;
    while got < HEADER_SIZE {
        match reader.read(&mut header_bytes[got..])? {
            0 => return Err(InspectError::TruncatedHeader { received: got }),
            n => got += n,
        }
    }
    let magic = be(&header_bytes[0..4]);
    let order = match magic {
        MAGIC_LE => ChecksumOrder::Little,
        MAGIC_BE => ChecksumOrder::Big,
        _ => {
            return Err(InspectError::InvalidHeader {
                offset: 0,
                message: format!("unrecognized magic 0x{magic:08x}"),
            })
        }
    };
    let version = be(&header_bytes[4..8]);
    if version != 3_007_000 {
        return Err(InspectError::InvalidHeader {
            offset: 4,
            message: format!("unsupported format version {version}"),
        });
    }
    let page_size = be(&header_bytes[8..12]);
    let page_size = if page_size == 1 { 65_536 } else { page_size };
    if !(512..=65_536).contains(&page_size) || !page_size.is_power_of_two() {
        return Err(InspectError::InvalidHeader {
            offset: 8,
            message: format!("invalid page size {page_size}"),
        });
    }
    if page_size > limits.max_page_size {
        return Err(InspectError::InvalidHeader {
            offset: 8,
            message: format!(
                "page size {page_size} exceeds configured maximum {}",
                limits.max_page_size
            ),
        });
    }
    let (h1, h2) = checksum(&header_bytes[..24], 0, 0, order);
    let expected_1 = be(&header_bytes[24..28]);
    let expected_2 = be(&header_bytes[28..32]);
    let mut diagnostics = Vec::new();
    if (h1, h2) != (expected_1, expected_2) {
        diagnostics.push(Diagnostic { kind: "header_checksum_failure".into(), offset: 24, message: format!("header checksum mismatch: stored ({expected_1:08x}, {expected_2:08x}), computed ({h1:08x}, {h2:08x})") });
    }
    let header = WalHeader {
        magic,
        format_version: version,
        page_size,
        checkpoint_sequence: be(&header_bytes[12..16]),
        salt_1: be(&header_bytes[16..20]),
        salt_2: be(&header_bytes[20..24]),
        checksum_1: expected_1,
        checksum_2: expected_2,
        checksum_byte_order: order.label().into(),
    };
    let mut analysis = Analysis {
        header,
        frames_seen: 0,
        valid_frames: 0,
        latest_commit_frame: None,
        committed_page_count: None,
        frames_after_commit: 0,
        incomplete_tail_bytes: 0,
        commits: Vec::new(),
        frames: Vec::new(),
        page_versions: Vec::new(),
        valid_ranges: Vec::new(),
        corrupt_ranges: Vec::new(),
        incomplete_ranges: Vec::new(),
        diagnostics,
        file_bytes_read: HEADER_SIZE as u64,
        limits_reached: Vec::new(),
    };
    if (h1, h2) != (expected_1, expected_2) {
        analysis.corrupt_ranges.push(FrameRange {
            first_frame: 0,
            last_frame: 0,
            start_offset: 0,
            end_offset: HEADER_SIZE as u64,
        });
        return Ok(analysis);
    }
    let mut offset = HEADER_SIZE as u64;
    let mut rolling = (expected_1, expected_2);
    let mut frame = vec![0u8; FRAME_HEADER_SIZE + page_size as usize];
    loop {
        if analysis.frames_seen >= limits.max_frames {
            analysis.limits_reached.push("max_frames".into());
            break;
        }
        if analysis.file_bytes_read >= limits.max_file_bytes {
            analysis.limits_reached.push("max_file_bytes".into());
            break;
        }
        let allowed =
            (limits.max_file_bytes - analysis.file_bytes_read).min(frame.len() as u64) as usize;
        let mut n = 0;
        while n < allowed {
            match reader.read(&mut frame[n..allowed])? {
                0 => break,
                read => n += read,
            }
        }
        analysis.file_bytes_read += n as u64;
        if n == 0 {
            break;
        }
        analysis.frames_seen += 1;
        if n < frame.len() {
            analysis.incomplete_tail_bytes = n;
            if n > 0 && analysis.diagnostics.len() < limits.max_diagnostics {
                analysis.diagnostics.push(Diagnostic {
                    kind: if analysis.file_bytes_read >= limits.max_file_bytes {
                        "max_file_bytes"
                    } else {
                        "torn_frame"
                    }
                    .into(),
                    offset,
                    message: format!("incomplete frame: received {n} of {} bytes", frame.len()),
                });
            }
            if n > 0 {
                analysis.frames.push(FrameDiagnostic {
                    frame: analysis.frames_seen,
                    offset,
                    page_number: (n >= 4).then(|| be(&frame[..4])),
                    commit_page_count: (n >= 8).then(|| be(&frame[4..8])),
                    status: "incomplete".into(),
                });
            }
            if n > 0 {
                analysis.incomplete_ranges.push(FrameRange {
                    first_frame: analysis.frames_seen,
                    last_frame: analysis.frames_seen,
                    start_offset: offset,
                    end_offset: offset + n as u64,
                });
            }
            break;
        }
        let page_no = be(&frame[0..4]);
        let commit_pages = be(&frame[4..8]);
        let salt1 = be(&frame[8..12]);
        let salt2 = be(&frame[12..16]);
        let stored1 = be(&frame[16..20]);
        let stored2 = be(&frame[20..24]);
        if (salt1, salt2) != (analysis.header.salt_1, analysis.header.salt_2) {
            if analysis.diagnostics.len() < limits.max_diagnostics {
                analysis.diagnostics.push(Diagnostic {
                    kind: "salt_mismatch".into(),
                    offset: offset + 8,
                    message: format!(
                        "frame salts ({salt1:08x}, {salt2:08x}) do not match WAL header"
                    ),
                });
            }
            analysis.frames.push(FrameDiagnostic {
                frame: analysis.frames_seen,
                offset,
                page_number: Some(page_no),
                commit_page_count: Some(commit_pages),
                status: "corrupt".into(),
            });
            analysis.corrupt_ranges.push(FrameRange {
                first_frame: analysis.frames_seen,
                last_frame: analysis.frames_seen,
                start_offset: offset,
                end_offset: offset + frame.len() as u64,
            });
            offset += frame.len() as u64;
            continue;
        }
        let mut checksum_input = Vec::with_capacity(FRAME_HEADER_SIZE - 8 + page_size as usize);
        checksum_input.extend_from_slice(&frame[..8]);
        checksum_input.extend_from_slice(&frame[24..]);
        let computed = checksum(&checksum_input, rolling.0, rolling.1, order);
        if computed != (stored1, stored2) {
            if analysis.diagnostics.len() < limits.max_diagnostics {
                analysis.diagnostics.push(Diagnostic { kind: "checksum_failure".into(), offset: offset + 16, message: format!("frame {} checksum mismatch: stored ({stored1:08x}, {stored2:08x}), computed ({:08x}, {:08x})", analysis.frames_seen, computed.0, computed.1) });
            }
            analysis.frames.push(FrameDiagnostic {
                frame: analysis.frames_seen,
                offset,
                page_number: Some(page_no),
                commit_page_count: Some(commit_pages),
                status: "corrupt".into(),
            });
            analysis.corrupt_ranges.push(FrameRange {
                first_frame: analysis.frames_seen,
                last_frame: analysis.frames_seen,
                start_offset: offset,
                end_offset: offset + frame.len() as u64,
            });
            offset += frame.len() as u64;
            continue;
        }
        if page_no == 0 {
            if analysis.diagnostics.len() < limits.max_diagnostics {
                analysis.diagnostics.push(Diagnostic {
                    kind: "invalid_page_number".into(),
                    offset,
                    message: "frame page number must be nonzero".into(),
                });
            }
            analysis.frames.push(FrameDiagnostic {
                frame: analysis.frames_seen,
                offset,
                page_number: Some(page_no),
                commit_page_count: Some(commit_pages),
                status: "corrupt".into(),
            });
            analysis.corrupt_ranges.push(FrameRange {
                first_frame: analysis.frames_seen,
                last_frame: analysis.frames_seen,
                start_offset: offset,
                end_offset: offset + frame.len() as u64,
            });
            break;
        }
        rolling = computed;
        analysis.valid_frames += 1;
        analysis.frames.push(FrameDiagnostic {
            frame: analysis.frames_seen,
            offset,
            page_number: Some(page_no),
            commit_page_count: Some(commit_pages),
            status: "valid".into(),
        });
        if let Some(range) = analysis.valid_ranges.last_mut() {
            range.last_frame = analysis.frames_seen;
            range.end_offset = offset + frame.len() as u64;
        } else {
            analysis.valid_ranges.push(FrameRange {
                first_frame: analysis.frames_seen,
                last_frame: analysis.frames_seen,
                start_offset: offset,
                end_offset: offset + frame.len() as u64,
            });
        }
        if let Some(existing) = analysis
            .page_versions
            .iter_mut()
            .find(|version| version.page_number == page_no)
        {
            existing.latest_frame = analysis.valid_frames;
        } else {
            analysis.page_versions.push(PageVersion {
                page_number: page_no,
                first_frame: analysis.valid_frames,
                latest_frame: analysis.valid_frames,
                committed_frame: None,
                committed: false,
            });
        }
        if commit_pages != 0 {
            analysis.latest_commit_frame = Some(analysis.valid_frames);
            analysis.committed_page_count = Some(commit_pages);
            analysis.commits.push(Commit {
                frame: analysis.valid_frames,
                page_count: commit_pages,
            });
            for version in &mut analysis.page_versions {
                version.committed = version.latest_frame <= analysis.valid_frames;
                version.committed_frame = version.committed.then_some(version.latest_frame);
            }
            analysis.frames_after_commit = 0;
        } else if analysis.latest_commit_frame.is_some() {
            analysis.frames_after_commit += 1;
        }
        offset += frame.len() as u64;
    }
    if let Some(commit_frame) = analysis.latest_commit_frame {
        analysis.frames_after_commit = analysis.valid_frames - commit_frame;
    } else {
        analysis.frames_after_commit = analysis.valid_frames;
    }
    if let Some(commit_frame) = analysis.latest_commit_frame {
        for version in &mut analysis.page_versions {
            version.committed = version.latest_frame <= commit_frame;
            version.committed_frame = version.committed.then_some(version.latest_frame);
        }
    } else {
        for version in &mut analysis.page_versions {
            version.committed = false;
            version.committed_frame = None;
        }
    }
    Ok(analysis)
}
