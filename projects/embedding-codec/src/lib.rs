//! A compact, checksummed codec for finite `f32` embedding vectors.
//!
//! The on-disk frame is little-endian and self-describing. Decoders validate
//! dimensions and lengths before allocating, and verify the complete payload
//! checksum before interpreting codebook or vector data.

use std::fmt;

const MAGIC: &[u8; 4] = b"EVC1";
const VERSION: u8 = 1;
const MAX_DIMENSION: usize = 1_000_000;
const MAX_CODEBOOK_ENTRIES: usize = 256;
const HEADER_BYTES: usize = 18;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    InvalidDimension,
    InvalidConfig(String),
    NonFinite,
    InvalidFrame(&'static str),
    ChecksumMismatch,
    LengthMismatch,
    EmptyTrainingSet,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimension => write!(f, "invalid vector dimension"),
            Self::InvalidConfig(s) => write!(f, "invalid configuration: {s}"),
            Self::NonFinite => write!(f, "vectors must contain only finite values"),
            Self::InvalidFrame(s) => write!(f, "invalid frame: {s}"),
            Self::ChecksumMismatch => write!(f, "frame checksum mismatch"),
            Self::LengthMismatch => write!(f, "frame length mismatch"),
            Self::EmptyTrainingSet => write!(f, "training set is empty"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantizerKind {
    Scalar = 1,
    Product = 2,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Codec {
    dimension: usize,
    kind: QuantizerKind,
    subvectors: usize,
    bits: u8,
    /// Scalar min/max or flattened [subvector][centroid][coordinate].
    metadata: Vec<f32>,
}

impl Codec {
    /// Train an 8-bit uniform scalar quantizer from vectors.
    pub fn train_scalar(vectors: &[Vec<f32>]) -> Result<Self, Error> {
        let dimension = validate_vectors(vectors)?;
        let mut low = f32::INFINITY;
        let mut high = f32::NEG_INFINITY;
        for vector in vectors {
            for &x in vector {
                low = low.min(x);
                high = high.max(x);
            }
        }
        Ok(Self {
            dimension,
            kind: QuantizerKind::Scalar,
            subvectors: 1,
            bits: 8,
            metadata: vec![low, high],
        })
    }

    /// Train deterministic product quantization with Lloyd iterations.
    /// `subvectors` must divide the dimension, and `centroids` is in 2..=256.
    pub fn train_product(
        vectors: &[Vec<f32>],
        subvectors: usize,
        centroids: usize,
        iterations: usize,
    ) -> Result<Self, Error> {
        let dimension = validate_vectors(vectors)?;
        if subvectors == 0 || !dimension.is_multiple_of(subvectors) {
            return Err(Error::InvalidConfig(
                "subvectors must divide the dimension".into(),
            ));
        }
        if !(2..=MAX_CODEBOOK_ENTRIES).contains(&centroids) {
            return Err(Error::InvalidConfig("centroids must be in 2..=256".into()));
        }
        if iterations == 0 || iterations > 1000 {
            return Err(Error::InvalidConfig(
                "iterations must be in 1..=1000".into(),
            ));
        }
        let width = dimension / subvectors;
        let mut metadata = Vec::with_capacity(subvectors * centroids * width);
        for part in 0..subvectors {
            let samples: Vec<&[f32]> = vectors
                .iter()
                .map(|v| &v[part * width..(part + 1) * width])
                .collect();
            let mut centers: Vec<Vec<f32>> = (0..centroids)
                .map(|c| samples[(c * samples.len()) / centroids].to_vec())
                .collect();
            for _ in 0..iterations {
                let mut sums = vec![vec![0.0f64; width]; centroids];
                let mut counts = vec![0usize; centroids];
                for sample in &samples {
                    let index = nearest(sample, &centers);
                    counts[index] += 1;
                    for (sum, &x) in sums[index].iter_mut().zip(*sample) {
                        *sum += f64::from(x);
                    }
                }
                for c in 0..centroids {
                    if counts[c] != 0 {
                        for i in 0..width {
                            centers[c][i] = (sums[c][i] / counts[c] as f64) as f32;
                        }
                    }
                }
            }
            for center in centers {
                metadata.extend(center);
            }
        }
        Ok(Self {
            dimension,
            kind: QuantizerKind::Product,
            subvectors,
            bits: if centroids <= 16 { 4 } else { 8 },
            metadata,
        })
    }

    pub fn dimension(&self) -> usize {
        self.dimension
    }
    pub fn kind(&self) -> QuantizerKind {
        self.kind
    }

    /// Serialize a model without a vector payload for reuse by the CLI.
    pub fn encode_model(&self) -> Vec<u8> {
        let mut frame = Vec::with_capacity(HEADER_BYTES + self.metadata.len() * 4 + 4);
        frame.extend_from_slice(MAGIC);
        frame.push(VERSION);
        frame.push(self.kind as u8);
        frame.push(self.bits);
        frame.push(1); // model-only frame
        frame.extend_from_slice(&(self.dimension as u32).to_le_bytes());
        frame.extend_from_slice(&(self.subvectors as u16).to_le_bytes());
        frame.extend_from_slice(&(self.metadata.len() as u32).to_le_bytes());
        for x in &self.metadata {
            frame.extend_from_slice(&x.to_le_bytes());
        }
        let checksum = checksum32(&frame);
        frame.extend_from_slice(&checksum.to_le_bytes());
        frame
    }

    /// Load a checked model-only frame.
    pub fn decode_model(frame: &[u8]) -> Result<Self, Error> {
        if frame.len() < HEADER_BYTES + 4 {
            return Err(Error::InvalidFrame("truncated model"));
        }
        if &frame[..4] != MAGIC || frame[4] != VERSION || frame[7] != 1 {
            return Err(Error::InvalidFrame("not a supported model frame"));
        }
        let dimension = u32::from_le_bytes(frame[8..12].try_into().expect("fixed header")) as usize;
        let subvectors =
            u16::from_le_bytes(frame[12..14].try_into().expect("fixed header")) as usize;
        let metadata_len =
            u32::from_le_bytes(frame[14..18].try_into().expect("fixed header")) as usize;
        if dimension == 0 || dimension > MAX_DIMENSION {
            return Err(Error::InvalidDimension);
        }
        let kind = match frame[5] {
            1 => QuantizerKind::Scalar,
            2 => QuantizerKind::Product,
            _ => return Err(Error::InvalidFrame("unknown quantizer")),
        };
        let bits = frame[6];
        let expected_meta = match kind {
            QuantizerKind::Scalar if subvectors == 1 && bits == 8 => 2,
            QuantizerKind::Product
                if subvectors != 0
                    && dimension.is_multiple_of(subvectors)
                    && (bits == 4 || bits == 8) =>
            {
                let entries = if bits == 4 { 16 } else { 256 };
                let implied_centroids = metadata_len
                    .checked_div(
                        subvectors
                            .checked_mul(dimension / subvectors)
                            .ok_or(Error::InvalidDimension)?,
                    )
                    .ok_or(Error::InvalidDimension)?;
                if implied_centroids < 2 || implied_centroids > entries {
                    return Err(Error::InvalidFrame("invalid product centroid count"));
                }
                metadata_len
            }
            _ => return Err(Error::InvalidFrame("invalid model configuration")),
        };
        if metadata_len != expected_meta {
            return Err(Error::InvalidFrame(
                "metadata length disagrees with configuration",
            ));
        }
        if metadata_len > MAX_DIMENSION.saturating_mul(256) {
            return Err(Error::InvalidDimension);
        }
        let metadata_bytes = metadata_len.checked_mul(4).ok_or(Error::InvalidDimension)?;
        if frame.len() != HEADER_BYTES + metadata_bytes + 4 {
            return Err(Error::LengthMismatch);
        }
        let stored =
            u32::from_le_bytes(frame[frame.len() - 4..].try_into().expect("fixed checksum"));
        if checksum32(&frame[..frame.len() - 4]) != stored {
            return Err(Error::ChecksumMismatch);
        }
        let metadata: Vec<f32> = frame[HEADER_BYTES..frame.len() - 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();
        if metadata.iter().any(|x| !x.is_finite()) {
            return Err(Error::InvalidFrame("non-finite metadata"));
        }
        if kind == QuantizerKind::Scalar && metadata[0] > metadata[1] {
            return Err(Error::InvalidFrame("reversed scalar range"));
        }
        Ok(Self {
            dimension,
            kind,
            subvectors,
            bits,
            metadata,
        })
    }

    pub fn encode(&self, vector: &[f32]) -> Result<Vec<u8>, Error> {
        if vector.len() != self.dimension {
            return Err(Error::InvalidDimension);
        }
        if vector.iter().any(|x| !x.is_finite()) {
            return Err(Error::NonFinite);
        }
        let mut payload = Vec::new();
        match self.kind {
            QuantizerKind::Scalar => {
                let low = self.metadata[0];
                let high = self.metadata[1];
                for &x in vector {
                    let q = if high == low {
                        0
                    } else {
                        ((((f64::from(x) - f64::from(low)) / (f64::from(high) - f64::from(low)))
                            * 255.0)
                            .round())
                        .clamp(0.0, 255.0) as u8
                    };
                    payload.push(q);
                }
            }
            QuantizerKind::Product => {
                let width = self.dimension / self.subvectors;
                let centroids = self.metadata.len() / self.dimension;
                let mut codes = Vec::with_capacity(self.subvectors);
                for part in 0..self.subvectors {
                    let start = part * centroids * width;
                    let centers: Vec<Vec<f32>> = self.metadata[start..start + centroids * width]
                        .chunks(width)
                        .map(<[f32]>::to_vec)
                        .collect();
                    codes.push(nearest(&vector[part * width..(part + 1) * width], &centers) as u8);
                }
                if self.bits == 4 {
                    for pair in codes.chunks(2) {
                        payload.push(pair[0] | (pair.get(1).copied().unwrap_or(0) << 4));
                    }
                } else {
                    payload = codes;
                }
            }
        }
        Ok(payload)
    }

    pub fn decode(&self, payload: &[u8]) -> Result<Vec<f32>, Error> {
        let expected = self.encoded_len();
        if payload.len() != expected {
            return Err(Error::LengthMismatch);
        }
        let mut vector = Vec::with_capacity(self.dimension);
        match self.kind {
            QuantizerKind::Scalar => {
                let low = self.metadata[0];
                let high = self.metadata[1];
                for &q in payload {
                    vector.push(if high == low {
                        low
                    } else {
                        (f64::from(low)
                            + (f64::from(q) / 255.0) * (f64::from(high) - f64::from(low)))
                            as f32
                    });
                }
            }
            QuantizerKind::Product => {
                let width = self.dimension / self.subvectors;
                let centroids = self.metadata.len() / self.dimension;
                for part in 0..self.subvectors {
                    let code = if self.bits == 4 {
                        (payload[part / 2] >> ((part % 2) * 4)) & 0x0f
                    } else {
                        payload[part]
                    } as usize;
                    if code >= centroids {
                        return Err(Error::InvalidFrame("centroid index out of range"));
                    }
                    let offset = part * centroids * width + code * width;
                    vector.extend_from_slice(&self.metadata[offset..offset + width]);
                }
            }
        }
        Ok(vector)
    }

    pub fn encoded_len(&self) -> usize {
        match self.kind {
            QuantizerKind::Scalar => self.dimension,
            QuantizerKind::Product => (self.subvectors * usize::from(self.bits)).div_ceil(8),
        }
    }

    /// Serialize model metadata and one encoded vector into a checked frame.
    pub fn encode_frame(&self, vector: &[f32]) -> Result<Vec<u8>, Error> {
        let payload = self.encode(vector)?;
        let meta_bytes = self
            .metadata
            .len()
            .checked_mul(4)
            .ok_or(Error::InvalidDimension)?;
        let total = HEADER_BYTES
            .checked_add(meta_bytes)
            .and_then(|n| n.checked_add(payload.len()))
            .and_then(|n| n.checked_add(4))
            .ok_or(Error::InvalidDimension)?;
        let mut frame = Vec::with_capacity(total);
        frame.extend_from_slice(MAGIC);
        frame.push(VERSION);
        frame.push(self.kind as u8);
        frame.push(self.bits);
        frame.push(0);
        frame.extend_from_slice(&(self.dimension as u32).to_le_bytes());
        frame.extend_from_slice(&(self.subvectors as u16).to_le_bytes());
        frame.extend_from_slice(&(self.metadata.len() as u32).to_le_bytes());
        for x in &self.metadata {
            frame.extend_from_slice(&x.to_le_bytes());
        }
        frame.extend_from_slice(&payload);
        let checksum = checksum32(&frame);
        frame.extend_from_slice(&checksum.to_le_bytes());
        Ok(frame)
    }

    /// Parse a single-vector frame with bounded metadata and vector allocation.
    pub fn decode_frame(frame: &[u8]) -> Result<(Self, Vec<f32>), Error> {
        if frame.len() < HEADER_BYTES + 4 {
            return Err(Error::InvalidFrame("truncated header"));
        }
        if &frame[..4] != MAGIC {
            return Err(Error::InvalidFrame("bad magic"));
        }
        if frame[4] != VERSION {
            return Err(Error::InvalidFrame("unsupported version"));
        }
        if frame[7] != 0 {
            return Err(Error::InvalidFrame("expected vector frame"));
        }
        let dimension = u32::from_le_bytes(frame[8..12].try_into().expect("fixed header")) as usize;
        let subvectors =
            u16::from_le_bytes(frame[12..14].try_into().expect("fixed header")) as usize;
        let metadata_len =
            u32::from_le_bytes(frame[14..18].try_into().expect("fixed header")) as usize;
        if dimension == 0 || dimension > MAX_DIMENSION {
            return Err(Error::InvalidDimension);
        }
        let kind = match frame[5] {
            1 => QuantizerKind::Scalar,
            2 => QuantizerKind::Product,
            _ => return Err(Error::InvalidFrame("unknown quantizer")),
        };
        let bits = frame[6];
        let expected_meta = match kind {
            QuantizerKind::Scalar => {
                if subvectors != 1 || bits != 8 {
                    return Err(Error::InvalidFrame("invalid scalar configuration"));
                }
                2
            }
            QuantizerKind::Product => {
                if subvectors == 0
                    || !dimension.is_multiple_of(subvectors)
                    || (bits != 4 && bits != 8)
                {
                    return Err(Error::InvalidFrame("invalid product configuration"));
                }
                let per_centroid = subvectors
                    .checked_mul(dimension / subvectors)
                    .ok_or(Error::InvalidDimension)?;
                if !metadata_len.is_multiple_of(per_centroid) {
                    return Err(Error::InvalidFrame("invalid product metadata length"));
                }
                let centroids = metadata_len / per_centroid;
                let max_centroids = if bits == 4 { 16 } else { 256 };
                if !(2..=max_centroids).contains(&centroids) {
                    return Err(Error::InvalidFrame("invalid product centroid count"));
                }
                metadata_len
            }
        };
        if metadata_len != expected_meta {
            return Err(Error::InvalidFrame(
                "metadata length disagrees with configuration",
            ));
        }
        if metadata_len > MAX_DIMENSION.saturating_mul(256) {
            return Err(Error::InvalidDimension);
        }
        let metadata_bytes = metadata_len.checked_mul(4).ok_or(Error::InvalidDimension)?;
        let payload_len = match kind {
            QuantizerKind::Scalar => dimension,
            QuantizerKind::Product => (subvectors * usize::from(bits)).div_ceil(8),
        };
        let expected_total = HEADER_BYTES
            .checked_add(metadata_bytes)
            .and_then(|n| n.checked_add(payload_len))
            .and_then(|n| n.checked_add(4))
            .ok_or(Error::InvalidDimension)?;
        if frame.len() != expected_total {
            return Err(Error::LengthMismatch);
        }
        let stored =
            u32::from_le_bytes(frame[frame.len() - 4..].try_into().expect("fixed checksum"));
        if checksum32(&frame[..frame.len() - 4]) != stored {
            return Err(Error::ChecksumMismatch);
        }
        let mut metadata = Vec::with_capacity(metadata_len);
        for chunk in frame[HEADER_BYTES..HEADER_BYTES + metadata_bytes]
            .as_chunks::<4>()
            .0
        {
            let x = f32::from_le_bytes(*chunk);
            if !x.is_finite() {
                return Err(Error::InvalidFrame("non-finite metadata"));
            }
            metadata.push(x);
        }
        if kind == QuantizerKind::Scalar && metadata[0] > metadata[1] {
            return Err(Error::InvalidFrame("reversed scalar range"));
        }
        let codec = Self {
            dimension,
            kind,
            subvectors,
            bits,
            metadata,
        };
        let payload = &frame[HEADER_BYTES + metadata_bytes..frame.len() - 4];
        Ok((codec.clone(), codec.decode(payload)?))
    }
}

fn validate_vectors(vectors: &[Vec<f32>]) -> Result<usize, Error> {
    let first = vectors.first().ok_or(Error::EmptyTrainingSet)?;
    if first.is_empty() || first.len() > MAX_DIMENSION {
        return Err(Error::InvalidDimension);
    }
    if vectors.iter().any(|v| v.len() != first.len()) {
        return Err(Error::InvalidDimension);
    }
    if vectors.iter().flatten().any(|x| !x.is_finite()) {
        return Err(Error::NonFinite);
    }
    Ok(first.len())
}

fn nearest(sample: &[f32], centers: &[Vec<f32>]) -> usize {
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for (index, center) in centers.iter().enumerate() {
        let distance: f64 = sample
            .iter()
            .zip(center)
            .map(|(&a, &b)| {
                let d = f64::from(a) - f64::from(b);
                d * d
            })
            .sum();
        if distance < best_distance {
            best = index;
            best_distance = distance;
        }
    }
    best
}

fn checksum32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<Vec<f32>> {
        (0..64)
            .map(|i| {
                (0..8)
                    .map(|j| ((i * 17 + j * 13) % 101) as f32 / 10.0)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn scalar_frame_roundtrip_and_corruption_rejection() {
        let vectors = fixture();
        let codec = Codec::train_scalar(&vectors).unwrap();
        let frame = codec.encode_frame(&vectors[3]).unwrap();
        let (_, decoded) = Codec::decode_frame(&frame).unwrap();
        assert_eq!(decoded.len(), 8);
        let mut corrupt = frame;
        corrupt[20] ^= 0x40;
        assert_eq!(Codec::decode_frame(&corrupt), Err(Error::ChecksumMismatch));
    }

    #[test]
    fn product_quantization_is_deterministic_and_compact() {
        let vectors = fixture();
        let a = Codec::train_product(&vectors, 4, 8, 8).unwrap();
        let b = Codec::train_product(&vectors, 4, 8, 8).unwrap();
        assert_eq!(a, b);
        let payload = a.encode(&vectors[10]).unwrap();
        assert_eq!(payload, b.encode(&vectors[10]).unwrap());
        assert_eq!(payload.len(), 2);
        assert_eq!(a.decode(&payload).unwrap().len(), 8);
    }
}
