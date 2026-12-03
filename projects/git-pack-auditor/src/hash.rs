use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::io::{self, Read, Seek, SeekFrom};
use std::str::FromStr;

const READ_BUFFER_SIZE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HashAlgorithm {
    Sha1,
    Sha256,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParseHashAlgorithmError;

impl std::fmt::Display for ParseHashAlgorithmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("expected sha1 or sha256")
    }
}

impl std::error::Error for ParseHashAlgorithmError {}

impl HashAlgorithm {
    pub fn parse(value: &str) -> Result<Self, ParseHashAlgorithmError> {
        value.parse()
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }

    pub const fn width(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
        }
    }

    pub const fn hex_width(self) -> usize {
        self.width() * 2
    }

    pub fn digest_bytes(self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => Sha1::digest(bytes).to_vec(),
            Self::Sha256 => Sha256::digest(bytes).to_vec(),
        }
    }

    /// Hash exactly `length` bytes starting at the beginning of `reader`.
    ///
    /// Reads use a fixed-size stack buffer, and an input shorter than the
    /// requested prefix returns `UnexpectedEof`.
    pub fn digest_reader_prefix<R: Read + Seek>(
        self,
        reader: &mut R,
        length: u64,
    ) -> io::Result<Vec<u8>> {
        match self {
            Self::Sha1 => digest_reader_prefix::<Sha1, _>(reader, length),
            Self::Sha256 => digest_reader_prefix::<Sha256, _>(reader, length),
        }
    }
}

impl FromStr for HashAlgorithm {
    type Err = ParseHashAlgorithmError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "sha1" | "sha-1" => Ok(Self::Sha1),
            "sha256" | "sha-256" => Ok(Self::Sha256),
            _ => Err(ParseHashAlgorithmError),
        }
    }
}

fn digest_reader_prefix<D, R>(reader: &mut R, length: u64) -> io::Result<Vec<u8>>
where
    D: Digest + Default,
    R: Read + Seek,
{
    reader.seek(SeekFrom::Start(0))?;

    let mut hasher = D::default();
    let mut buffer = [0u8; READ_BUFFER_SIZE];
    let mut remaining = length;
    while remaining > 0 {
        let bytes_to_read = remaining.min(buffer.len() as u64) as usize;
        reader.read_exact(&mut buffer[..bytes_to_read])?;
        hasher.update(&buffer[..bytes_to_read]);
        remaining -= bytes_to_read as u64;
    }

    Ok(hasher.finalize().to_vec())
}

pub fn lowercase_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    result
}
