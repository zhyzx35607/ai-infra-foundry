use crate::{checked_elements, validate_nonzero, Error};

/// Four-bit value interpretation used by the packed nibble stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuantizationKind {
    /// Two's-complement range `-8..=7`.
    Signed,
    /// Integer range `0..=15`.
    Unsigned,
}

impl QuantizationKind {
    fn bounds(self) -> (i32, i32) {
        match self {
            Self::Signed => (-8, 7),
            Self::Unsigned => (0, 15),
        }
    }
}

/// Quantized matrix weights and the per-output-channel, per-K-group metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct PackedWeights {
    k: usize,
    n: usize,
    group_size: usize,
    groups_per_channel: usize,
    kind: QuantizationKind,
    nibbles: Vec<u8>,
    scales: Vec<f32>,
    zero_points: Vec<i8>,
}

impl PackedWeights {
    /// Quantize row-major `[K, N]` weights with affine per-group parameters.
    ///
    /// Each output channel is quantized independently in K-sized groups. The
    /// calibration bounds include zero, and scale is their range divided by
    /// `(qmax - qmin)`. The zero point is rounded to the nearest integer, then
    /// clamped to the encoding range. Quantized values are rounded to nearest
    /// with ties away from zero and saturated.
    pub fn pack(
        values: &[f32],
        k: usize,
        n: usize,
        group_size: usize,
        kind: QuantizationKind,
    ) -> Result<Self, Error> {
        validate_nonzero("K", k)?;
        validate_nonzero("N", n)?;
        validate_nonzero("group_size", group_size).map_err(|_| Error::InvalidGroupSize)?;
        let elements = checked_elements(k, n)?;
        if values.len() != elements {
            return Err(Error::ShapeMismatch {
                expected: elements,
                actual: values.len(),
            });
        }
        if let Some((index, _)) = values
            .iter()
            .enumerate()
            .find(|(_, value)| !value.is_finite())
        {
            return Err(Error::NonFiniteValue { index });
        }

        let groups_per_channel = k.div_ceil(group_size);
        let group_count = checked_elements(n, groups_per_channel)?;
        let packed_len = elements.checked_add(1).ok_or(Error::DimensionOverflow)? / 2;
        let mut result = Self {
            k,
            n,
            group_size,
            groups_per_channel,
            kind,
            nibbles: vec![0; packed_len],
            scales: Vec::with_capacity(group_count),
            zero_points: Vec::with_capacity(group_count),
        };

        let (qmin, qmax) = kind.bounds();
        for channel in 0..n {
            for group in 0..groups_per_channel {
                let start_k = group * group_size;
                let end_k = start_k.saturating_add(group_size).min(k);
                let (scale, zero_point) =
                    quantization_parameters(values, n, channel, start_k, end_k, qmin, qmax);
                let metadata_index = channel * groups_per_channel + group;
                result.scales.push(scale);
                result.zero_points.push(zero_point as i8);
                for row in start_k..end_k {
                    let value = f64::from(values[row * n + channel]);
                    let quantized = ((value / f64::from(scale)).round() + f64::from(zero_point))
                        .clamp(f64::from(qmin), f64::from(qmax))
                        as i32;
                    let linear_index = row * n + channel;
                    result.set_nibble(linear_index, encode_nibble(kind, quantized));
                }
                debug_assert!(metadata_index < group_count);
            }
        }
        result.validate()?;
        Ok(result)
    }

    /// Construct a packed matrix from externally stored nibbles and metadata.
    ///
    /// Nibbles use row-major `[K, N]` order and are low-nibble first. If the
    /// matrix contains an odd number of values, the unused high nibble of its
    /// final byte must be zero.
    pub fn from_packed_parts(
        k: usize,
        n: usize,
        group_size: usize,
        kind: QuantizationKind,
        nibbles: Vec<u8>,
        scales: Vec<f32>,
        zero_points: Vec<i8>,
    ) -> Result<Self, Error> {
        validate_nonzero("K", k)?;
        validate_nonzero("N", n)?;
        validate_nonzero("group_size", group_size).map_err(|_| Error::InvalidGroupSize)?;
        let groups_per_channel = k.div_ceil(group_size);
        let packed = Self {
            k,
            n,
            group_size,
            groups_per_channel,
            kind,
            nibbles,
            scales,
            zero_points,
        };
        packed.validate()?;
        Ok(packed)
    }

    /// Decode to row-major `[K, N]` floating-point weights.
    pub fn unpack(&self) -> Result<Vec<f32>, Error> {
        self.validate()?;
        let mut output = vec![0.0; checked_elements(self.k, self.n)?];
        for channel in 0..self.n {
            for row in 0..self.k {
                let packed_index = row * self.n + channel;
                let group = channel * self.groups_per_channel + row / self.group_size;
                let q = decode_nibble(self.kind, self.nibble(packed_index));
                output[row * self.n + channel] =
                    (f32::from(q) - f32::from(self.zero_points[group])) * self.scales[group];
            }
        }
        Ok(output)
    }

    /// Total bytes occupied by nibbles, scales, and zero points.
    pub fn bytes(&self) -> usize {
        self.nibbles
            .len()
            .saturating_add(self.scales.len().saturating_mul(std::mem::size_of::<f32>()))
            .saturating_add(self.zero_points.len())
    }

    pub fn k(&self) -> usize {
        self.k
    }

    pub fn n(&self) -> usize {
        self.n
    }

    pub fn group_size(&self) -> usize {
        self.group_size
    }

    pub fn kind(&self) -> QuantizationKind {
        self.kind
    }

    pub fn scales(&self) -> &[f32] {
        &self.scales
    }

    pub fn zero_points(&self) -> &[i8] {
        &self.zero_points
    }

    pub fn packed_nibbles(&self) -> &[u8] {
        &self.nibbles
    }

    /// Verify packed length, metadata ranges, and final-byte nibble padding.
    pub fn validate(&self) -> Result<(), Error> {
        validate_nonzero("K", self.k)?;
        validate_nonzero("N", self.n)?;
        validate_nonzero("group_size", self.group_size).map_err(|_| Error::InvalidGroupSize)?;
        let groups_per_channel = self.k.div_ceil(self.group_size);
        if groups_per_channel != self.groups_per_channel {
            return Err(Error::InvalidMetadataLength {
                expected: checked_elements(self.n, groups_per_channel)?,
                actual: self.scales.len(),
            });
        }
        let elements = checked_elements(self.k, self.n)?;
        let expected_bytes = elements.checked_add(1).ok_or(Error::DimensionOverflow)? / 2;
        if self.nibbles.len() != expected_bytes {
            return Err(Error::InvalidPackedLength {
                expected: expected_bytes,
                actual: self.nibbles.len(),
            });
        }
        let expected_groups = checked_elements(self.n, self.groups_per_channel)?;
        if self.scales.len() != expected_groups {
            return Err(Error::InvalidMetadataLength {
                expected: expected_groups,
                actual: self.scales.len(),
            });
        }
        if self.zero_points.len() != expected_groups {
            return Err(Error::InvalidMetadataLength {
                expected: expected_groups,
                actual: self.zero_points.len(),
            });
        }
        let (qmin, qmax) = self.kind.bounds();
        for group in 0..expected_groups {
            if !self.scales[group].is_finite() || self.scales[group] <= 0.0 {
                return Err(Error::InvalidScale { group });
            }
            let zero_point = i32::from(self.zero_points[group]);
            if zero_point < qmin || zero_point > qmax {
                return Err(Error::InvalidZeroPoint {
                    group,
                    value: self.zero_points[group],
                });
            }
        }
        if elements % 2 == 1 && self.nibbles.last().is_some_and(|byte| byte & 0xf0 != 0) {
            return Err(Error::InvalidPadding);
        }
        Ok(())
    }

    pub(crate) fn dequantized_at(&self, channel: usize, row: usize) -> f32 {
        let packed_index = row * self.n + channel;
        let group = channel * self.groups_per_channel + row / self.group_size;
        let q = decode_nibble(self.kind, self.nibble(packed_index));
        (f32::from(q) - f32::from(self.zero_points[group])) * self.scales[group]
    }

    fn nibble(&self, index: usize) -> u8 {
        let byte = self.nibbles[index / 2];
        if index.is_multiple_of(2) {
            byte & 0x0f
        } else {
            byte >> 4
        }
    }

    fn set_nibble(&mut self, index: usize, nibble: u8) {
        let byte = &mut self.nibbles[index / 2];
        if index.is_multiple_of(2) {
            *byte = (*byte & 0xf0) | (nibble & 0x0f);
        } else {
            *byte = (*byte & 0x0f) | ((nibble & 0x0f) << 4);
        }
    }

    pub(crate) fn dimensions_match(&self, k: usize, n: usize) -> bool {
        self.k == k && self.n == n
    }
}

fn quantization_parameters(
    values: &[f32],
    n: usize,
    channel: usize,
    start_k: usize,
    end_k: usize,
    qmin: i32,
    qmax: i32,
) -> (f32, i32) {
    let mut minimum = f64::INFINITY;
    let mut maximum = f64::NEG_INFINITY;
    for row in start_k..end_k {
        let value = f64::from(values[row * n + channel]);
        minimum = minimum.min(value);
        maximum = maximum.max(value);
    }

    // Include zero in the calibrated interval so unsigned groups containing
    // negative values and signed groups with asymmetric ranges remain affine.
    minimum = minimum.min(0.0);
    maximum = maximum.max(0.0);
    let range = f64::from(qmax - qmin);
    let (scale, zero_point) = if minimum == maximum {
        if minimum == 0.0 {
            (1.0, 0)
        } else if minimum > 0.0 {
            (minimum / range, qmin)
        } else {
            (-minimum / range, qmax)
        }
    } else {
        let scale = (maximum - minimum) / range;
        let zero_point = (f64::from(qmin) - minimum / scale)
            .round()
            .clamp(f64::from(qmin), f64::from(qmax)) as i32;
        (scale, zero_point)
    };
    // A subnormal input range can yield a scale below the smallest f32. Keeping
    // the scale positive avoids a division-by-zero quantizer for those values.
    let scale = (scale as f32).max(f32::from_bits(1));
    (scale, zero_point)
}

fn encode_nibble(kind: QuantizationKind, value: i32) -> u8 {
    match kind {
        QuantizationKind::Signed => (value as i8 as u8) & 0x0f,
        QuantizationKind::Unsigned => value as u8 & 0x0f,
    }
}

fn decode_nibble(kind: QuantizationKind, nibble: u8) -> i8 {
    match kind {
        QuantizationKind::Signed if nibble & 0x08 != 0 => (nibble as i8) - 16,
        QuantizationKind::Signed | QuantizationKind::Unsigned => nibble as i8,
    }
}
