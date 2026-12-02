//! Bounded-memory Levenshtein distance for thresholded fuzzy lookup.
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kernel {
    Scalar,
    Simd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineError {
    LengthOverflow,
}
impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for EngineError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchResult {
    pub distance: Option<usize>,
    pub within_threshold: bool,
}

/// Selects the best available comparison kernel at runtime.
pub fn best_kernel() -> Kernel {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if std::is_x86_feature_detected!("sse2") {
        return Kernel::Simd;
    }
    #[cfg(target_arch = "aarch64")]
    {
        return Kernel::Simd;
    }
    Kernel::Scalar
}

/// Returns the exact distance when it is at most `threshold`; otherwise returns `None`.
pub fn distance_within(a: &[u8], b: &[u8], threshold: usize) -> Result<Option<usize>, EngineError> {
    distance_within_kernel(a, b, threshold, Kernel::Scalar)
}

/// Same operation using a selected kernel. The SIMD kernel accelerates equality preparation;
/// recurrence remains banded and uses two rows, independent of input lengths.
pub fn distance_within_kernel(
    a: &[u8],
    b: &[u8],
    threshold: usize,
    kernel: Kernel,
) -> Result<Option<usize>, EngineError> {
    let use_simd = kernel == Kernel::Simd && threshold >= 16;
    if a.len().abs_diff(b.len()) > threshold {
        return Ok(None);
    }
    if a.is_empty() {
        return Ok((b.len() <= threshold).then_some(b.len()));
    }
    if b.is_empty() {
        return Ok((a.len() <= threshold).then_some(a.len()));
    }
    let inf = threshold
        .checked_add(1)
        .ok_or(EngineError::LengthOverflow)?;
    let mut prev = vec![inf; b.len() + 1];
    let mut curr = vec![inf; b.len() + 1];
    for (j, value) in prev.iter_mut().enumerate().take(b.len().min(threshold) + 1) {
        *value = j;
    }
    for i in 1..=a.len() {
        let lo = i.saturating_sub(threshold).max(1);
        let hi = i.saturating_add(threshold).min(b.len());
        if lo > hi {
            return Ok(None);
        }
        if lo == 1 {
            curr[0] = i.min(inf);
        } else {
            curr[lo - 1] = inf;
        }
        let mut row_min = inf;
        // SIMD equality batches are only useful for sufficiently wide active bands.
        let equal = if use_simd && hi - lo + 1 >= 16 {
            equal_positions(&a[i - 1..i], &b[lo - 1..hi])
        } else {
            Vec::new()
        };
        for j in lo..=hi {
            let same = if equal.is_empty() {
                a[i - 1] == b[j - 1]
            } else {
                equal[j - lo]
            };
            let cost = usize::from(!same);
            let value = (prev[j].saturating_add(1))
                .min(curr[j - 1].saturating_add(1))
                .min(prev[j - 1].saturating_add(cost))
                .min(inf);
            curr[j] = value;
            row_min = row_min.min(value);
        }
        if row_min > threshold {
            return Ok(None);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    let result = prev[b.len()];
    Ok((result <= threshold).then_some(result))
}

// Produces comparison flags for a scalar byte against a slice. SSE2 compares 16 bytes at once;
// the result is consumed by the exact same DP recurrence as the scalar reference.
fn equal_positions(one: &[u8], many: &[u8]) -> Vec<bool> {
    let mut out = vec![false; many.len()];
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if std::is_x86_feature_detected!("sse2") {
        // SAFETY: runtime feature check guarantees SSE2 on supported x86 targets.
        unsafe {
            x86_equal(one[0], many, &mut out);
        }
        return out;
    }
    #[cfg(target_arch = "aarch64")]
    {
        equal_positions_arch(one[0], many, &mut out);
        return out;
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
    for (dst, &byte) in out.iter_mut().zip(many) {
        *dst = byte == one[0];
    }
    out
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "sse2")]
unsafe fn x86_equal(byte: u8, many: &[u8], out: &mut [bool]) {
    use std::arch::x86_64::*;
    let needle = _mm_set1_epi8(byte as i8);
    let mut i = 0;
    while i + 16 <= many.len() {
        let v = unsafe { _mm_loadu_si128(many.as_ptr().add(i).cast()) };
        let mask = _mm_movemask_epi8(_mm_cmpeq_epi8(v, needle)) as u32;
        for lane in 0..16 {
            out[i + lane] = mask & (1 << lane) != 0;
        }
        i += 16;
    }
    for k in i..many.len() {
        out[k] = many[k] == byte;
    }
}

#[cfg(target_arch = "aarch64")]
fn equal_positions_arch(byte: u8, many: &[u8], out: &mut [bool]) {
    use std::arch::aarch64::*;
    unsafe {
        let needle = vdupq_n_u8(byte);
        let mut i = 0;
        while i + 16 <= many.len() {
            let v = vld1q_u8(many.as_ptr().add(i));
            let eq = vceqq_u8(v, needle);
            let mut lanes = [0u8; 16];
            vst1q_u8(lanes.as_mut_ptr(), eq);
            for lane in 0..16 {
                out[i + lane] = lanes[lane] != 0;
            }
            i += 16;
        }
        for k in i..many.len() {
            out[k] = many[k] == byte;
        }
    }
}

/// Batch evaluation reuses one result per candidate and never builds a pairwise matrix.
pub fn search_batch(
    query: &[u8],
    candidates: &[&[u8]],
    threshold: usize,
    kernel: Kernel,
) -> Result<Vec<MatchResult>, EngineError> {
    candidates
        .iter()
        .map(|candidate| {
            let distance = distance_within_kernel(query, candidate, threshold, kernel)?;
            Ok(MatchResult {
                within_threshold: distance.is_some(),
                distance,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn threshold_boundaries_and_empty_inputs() {
        assert_eq!(distance_within(b"kitten", b"sitting", 3).unwrap(), Some(3));
        assert_eq!(distance_within(b"kitten", b"sitting", 2).unwrap(), None);
        assert_eq!(distance_within(b"", b"abc", 2).unwrap(), None);
        assert_eq!(distance_within(b"", b"abc", 3).unwrap(), Some(3));
        assert_eq!(distance_within(b"same", b"same", 0).unwrap(), Some(0));
        assert_eq!(distance_within(b"a", b"long", 2).unwrap(), None);
    }
    #[test]
    fn kernels_agree_on_seeded_and_band_edges() {
        let mut seed = 0x343u64;
        for n in 0..48 {
            for m in 0..48 {
                let mut a = vec![0; n];
                let mut b = vec![0; m];
                for x in a.iter_mut().chain(b.iter_mut()) {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    *x = (seed >> 32) as u8;
                }
                for t in 0..8 {
                    assert_eq!(
                        distance_within_kernel(&a, &b, t, Kernel::Scalar).unwrap(),
                        distance_within_kernel(&a, &b, t, Kernel::Simd).unwrap()
                    );
                }
            }
        }
    }
    #[test]
    fn batch_reports_distance_and_match_flag() {
        let c: [&[u8]; 3] = [b"book", b"back", b"boook"];
        let r = search_batch(b"book", &c, 1, best_kernel()).unwrap();
        assert_eq!(
            r,
            vec![
                MatchResult {
                    distance: Some(0),
                    within_threshold: true
                },
                MatchResult {
                    distance: None,
                    within_threshold: false
                },
                MatchResult {
                    distance: Some(1),
                    within_threshold: true
                }
            ]
        );
    }
}
