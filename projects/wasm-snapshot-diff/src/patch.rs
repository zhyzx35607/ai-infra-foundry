//! Deterministic page-aware state diffs and restore validation.
//!
//! A patch stores the target's non-memory state and only changed memory pages.
//! The patch format is declarative: applying one never loads or executes Wasm.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    compat::validate_compatible,
    error::{Error, Result},
    schema::{Limits, MemoryPage, Snapshot, FORMAT_VERSION, PAGE_SIZE},
};

/// A run stores `skip` zero bytes followed by `bytes` in an XOR delta.
/// Runs are ordered and their byte payloads are always non-empty.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ZeroRun {
    pub skip: u64,
    pub bytes: Vec<u8>,
}

/// Page data representation. XOR is relative to the corresponding source page;
/// zero-run is a sparse XOR delta; literal replaces the page bytes outright.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum PageEncoding {
    Xor(Vec<u8>),
    ZeroRun(Vec<ZeroRun>),
    Literal(Vec<u8>),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PagePatch {
    pub index: u64,
    pub before_len: u64,
    pub after_len: u64,
    pub encoding: PageEncoding,
}

/// Size accounting compares the JSON size of all three encodings for each
/// changed page. `serialized_json_bytes` is the exact serialized patch size,
/// including this estimate field.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PatchEstimate {
    pub changed_pages: u64,
    pub full_memory_bytes: u64,
    pub xor_payload_bytes: u64,
    pub zero_run_payload_bytes: u64,
    pub literal_payload_bytes: u64,
    pub selected_payload_bytes: u64,
    pub serialized_json_bytes: u64,
}

/// A restore plan contains target state metadata with an empty memory-page list,
/// plus changed pages. The source and target digests protect exact reconstruction.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub format_version: u32,
    pub source_digest: String,
    pub target_digest: String,
    pub target_snapshot: Snapshot,
    pub target_page_count: u64,
    pub pages: Vec<PagePatch>,
    pub estimate: PatchEstimate,
}

/// Generate a deterministic page patch after validating snapshot bounds and layout.
pub fn diff_snapshots(before: &Snapshot, after: &Snapshot) -> Result<Patch> {
    before.validate(&Limits::default())?;
    after.validate(&Limits::default())?;
    require_compatible(before, after)?;

    let source_digest = snapshot_digest(before)?;
    let target_digest = snapshot_digest(after)?;
    let mut estimate = PatchEstimate::default();
    let mut pages = Vec::new();

    for target_page in &after.memory.pages {
        let old_page = before
            .memory
            .pages
            .get(usize::try_from(target_page.index).map_err(|_| {
                Error::Bounds("source page index does not fit this platform".to_owned())
            })?);
        let old_bytes = old_page.map_or(&[][..], |page| page.bytes.as_slice());
        if old_bytes == target_page.bytes.as_slice() {
            continue;
        }

        let xor = xor_delta(old_bytes, &target_page.bytes);
        let zero_runs = encode_zero_runs(&xor)?;
        let candidates = [
            PageEncoding::Xor(xor),
            PageEncoding::ZeroRun(zero_runs),
            PageEncoding::Literal(target_page.bytes.clone()),
        ];
        let mut measured = Vec::with_capacity(candidates.len());
        for (rank, encoding) in candidates.into_iter().enumerate() {
            let size = serialized_size(&encoding)?;
            measured.push((size, rank, encoding));
        }
        measured.sort_by_key(|(size, rank, _)| (*size, *rank));
        let (selected_size, _, encoding) = measured.remove(0);
        let before_len = u64::try_from(old_bytes.len())
            .map_err(|_| Error::Bounds("source page length overflow".to_owned()))?;
        let after_len = u64::try_from(target_page.bytes.len())
            .map_err(|_| Error::Bounds("target page length overflow".to_owned()))?;
        pages.push(PagePatch {
            index: target_page.index,
            before_len,
            after_len,
            encoding,
        });
        estimate.changed_pages = estimate
            .changed_pages
            .checked_add(1)
            .ok_or_else(|| Error::Bounds("changed page count overflow".to_owned()))?;
        estimate.xor_payload_bytes = checked_add(
            estimate.xor_payload_bytes,
            serialized_size(&PageEncoding::Xor(xor_delta(old_bytes, &target_page.bytes)))?,
        )?;
        let delta = xor_delta(old_bytes, &target_page.bytes);
        estimate.zero_run_payload_bytes = checked_add(
            estimate.zero_run_payload_bytes,
            serialized_size(&PageEncoding::ZeroRun(encode_zero_runs(&delta)?))?,
        )?;
        estimate.literal_payload_bytes = checked_add(
            estimate.literal_payload_bytes,
            serialized_size(&PageEncoding::Literal(target_page.bytes.clone()))?,
        )?;
        estimate.selected_payload_bytes =
            checked_add(estimate.selected_payload_bytes, selected_size)?;
    }

    for page in &after.memory.pages {
        estimate.full_memory_bytes = checked_add(estimate.full_memory_bytes, page.bytes.len())?;
    }

    let mut target_snapshot = after.clone();
    target_snapshot.memory.pages.clear();
    let mut patch = Patch {
        format_version: FORMAT_VERSION,
        source_digest,
        target_digest,
        target_snapshot,
        target_page_count: u64::try_from(after.memory.pages.len())
            .map_err(|_| Error::Bounds("target page count overflow".to_owned()))?,
        pages,
        estimate,
    };
    patch.estimate.serialized_json_bytes = serialized_patch_size(&mut patch)?;
    Ok(patch)
}

/// Apply a patch only after validating the source digest, every page operation,
/// reconstructed target schema, compatibility, and final target digest.
pub fn apply_patch(before: &Snapshot, patch: &Patch) -> Result<Snapshot> {
    before.validate(&Limits::default())?;
    if patch.format_version != FORMAT_VERSION {
        return Err(Error::Patch(format!(
            "unsupported patch format version {}",
            patch.format_version
        )));
    }
    if snapshot_digest(before)? != patch.source_digest {
        return Err(Error::Patch("source snapshot digest mismatch".to_owned()));
    }
    if !patch.target_snapshot.memory.pages.is_empty() {
        return Err(Error::Patch(
            "target snapshot must not embed memory pages".to_owned(),
        ));
    }
    let target_count = usize::try_from(patch.target_page_count)
        .map_err(|_| Error::Bounds("target page count does not fit this platform".to_owned()))?;
    let page_size = usize::try_from(patch.target_snapshot.memory.page_size)
        .map_err(|_| Error::Bounds("page size does not fit this platform".to_owned()))?;
    if page_size != PAGE_SIZE {
        return Err(Error::Patch("invalid target page size".to_owned()));
    }
    if target_count > maximum_page_count(&patch.target_snapshot)? {
        return Err(Error::Bounds(
            "target memory page count exceeds declared or configured maximum".to_owned(),
        ));
    }
    if patch.pages.len() > target_count {
        return Err(Error::Patch(
            "page operation count exceeds target page count".to_owned(),
        ));
    }

    let mut previous_index = None;
    for operation in &patch.pages {
        if previous_index.is_some_and(|previous| operation.index <= previous) {
            return Err(Error::Patch(
                "page operations must be strictly increasing and unique".to_owned(),
            ));
        }
        previous_index = Some(operation.index);
        if operation.index >= patch.target_page_count {
            return Err(Error::Patch(format!(
                "page operation {} is outside target memory",
                operation.index
            )));
        }
        let index = usize::try_from(operation.index)
            .map_err(|_| Error::Bounds("page index does not fit this platform".to_owned()))?;
        let source_bytes = before
            .memory
            .pages
            .get(index)
            .map_or(&[][..], |page| page.bytes.as_slice());
        if u64::try_from(source_bytes.len()).ok() != Some(operation.before_len) {
            return Err(Error::Patch(format!(
                "source length mismatch for page {}",
                operation.index
            )));
        }
        if operation.after_len > u64::try_from(page_size).unwrap_or(u64::MAX) {
            return Err(Error::Patch(format!(
                "target length exceeds page size for page {}",
                operation.index
            )));
        }
    }

    let mut result = patch.target_snapshot.clone();
    result.memory.pages.reserve(target_count);
    for index in 0..target_count {
        let page_index =
            u64::try_from(index).map_err(|_| Error::Bounds("page index overflow".to_owned()))?;
        let source = before.memory.pages.get(index);
        let operation = patch
            .pages
            .binary_search_by_key(&page_index, |page| page.index);
        let bytes = match operation {
            Ok(operation_index) => {
                let page_patch = &patch.pages[operation_index];
                apply_page(
                    source.map_or(&[][..], |page| page.bytes.as_slice()),
                    page_patch,
                )?
            }
            Err(_) => source
                .ok_or_else(|| {
                    Error::Patch(format!(
                        "new target page {page_index} has no page operation"
                    ))
                })?
                .bytes
                .clone(),
        };
        result.memory.pages.push(MemoryPage {
            index: page_index,
            bytes,
        });
    }

    result.validate(&Limits::default())?;
    require_compatible(before, &result)?;
    if snapshot_digest(&result)? != patch.target_digest {
        return Err(Error::Patch(
            "reconstructed target digest mismatch".to_owned(),
        ));
    }
    let expected = diff_snapshots(before, &result)?;
    if expected.pages != patch.pages || expected.estimate != patch.estimate {
        return Err(Error::Patch(
            "page operations or size estimates are not canonical".to_owned(),
        ));
    }
    Ok(result)
}

fn apply_page(source: &[u8], patch: &PagePatch) -> Result<Vec<u8>> {
    let output_len = usize::try_from(patch.after_len)
        .map_err(|_| Error::Bounds("target page length does not fit this platform".to_owned()))?;
    let mut output = match &patch.encoding {
        PageEncoding::Literal(bytes) => {
            if bytes.len() != output_len {
                return Err(Error::Patch(format!(
                    "literal length mismatch for page {}",
                    patch.index
                )));
            }
            bytes.clone()
        }
        PageEncoding::Xor(delta) => {
            if delta.len() != output_len {
                return Err(Error::Patch(format!(
                    "XOR length mismatch for page {}",
                    patch.index
                )));
            }
            delta.clone()
        }
        PageEncoding::ZeroRun(runs) => decode_zero_runs(runs, output_len, patch.index)?,
    };
    if !matches!(&patch.encoding, PageEncoding::Literal(_)) {
        for (offset, byte) in output.iter_mut().enumerate() {
            *byte ^= source.get(offset).copied().unwrap_or(0);
        }
    }
    Ok(output)
}

fn decode_zero_runs(runs: &[ZeroRun], output_len: usize, page_index: u64) -> Result<Vec<u8>> {
    let mut delta = vec![0; output_len];
    let mut cursor = 0usize;
    for run in runs {
        if run.bytes.is_empty() {
            return Err(Error::Patch(format!(
                "empty zero-run payload for page {page_index}"
            )));
        }
        let skip = usize::try_from(run.skip)
            .map_err(|_| Error::Bounds("zero-run length does not fit this platform".to_owned()))?;
        cursor = cursor
            .checked_add(skip)
            .ok_or_else(|| Error::Patch("zero-run offset overflow".to_owned()))?;
        let end = cursor
            .checked_add(run.bytes.len())
            .ok_or_else(|| Error::Patch("zero-run length overflow".to_owned()))?;
        let destination = delta
            .get_mut(cursor..end)
            .ok_or_else(|| Error::Patch(format!("zero-run exceeds page {page_index} length")))?;
        destination.copy_from_slice(&run.bytes);
        cursor = end;
    }
    Ok(delta)
}

fn xor_delta(before: &[u8], after: &[u8]) -> Vec<u8> {
    after
        .iter()
        .enumerate()
        .map(|(index, byte)| *byte ^ before.get(index).copied().unwrap_or(0))
        .collect()
}

fn encode_zero_runs(delta: &[u8]) -> Result<Vec<ZeroRun>> {
    let mut runs: Vec<ZeroRun> = Vec::new();
    let mut cursor = 0usize;
    let mut previous_end = 0usize;
    while cursor < delta.len() {
        while cursor < delta.len() && delta[cursor] == 0 {
            cursor += 1;
        }
        if cursor == delta.len() {
            break;
        }
        let start = cursor;
        while cursor < delta.len() && delta[cursor] != 0 {
            cursor += 1;
        }
        let skip = u64::try_from(
            start
                .checked_sub(previous_end)
                .ok_or_else(|| Error::Patch("zero-run order underflow".to_owned()))?,
        )
        .map_err(|_| Error::Bounds("zero-run offset overflow".to_owned()))?;
        runs.push(ZeroRun {
            skip,
            bytes: delta[start..cursor].to_vec(),
        });
        previous_end = cursor;
    }
    Ok(runs)
}

fn maximum_page_count(snapshot: &Snapshot) -> Result<usize> {
    let declared = snapshot
        .memory
        .maximum_pages
        .unwrap_or(u64::MAX)
        .min(Limits::default().max_memory_pages);
    usize::try_from(declared).map_err(|_| Error::Bounds("memory page limit overflow".to_owned()))
}

fn require_compatible(before: &Snapshot, after: &Snapshot) -> Result<()> {
    let report = validate_compatible(before, after);
    if report.compatible {
        Ok(())
    } else {
        Err(Error::Incompatible(report.diagnostics.join("; ")))
    }
}

fn snapshot_digest(snapshot: &Snapshot) -> Result<String> {
    let bytes =
        serde_json::to_vec(snapshot).map_err(|error| Error::Serialization(error.to_string()))?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

fn serialized_size<T: Serialize>(value: &T) -> Result<usize> {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|error| Error::Serialization(error.to_string()))
}

fn serialized_patch_size(patch: &mut Patch) -> Result<u64> {
    // The size field contributes only a few decimal digits. Iterate to a fixed
    // point so it exactly describes the serialized object that contains it.
    for _ in 0..16 {
        let size = u64::try_from(serialized_size(patch)?)
            .map_err(|_| Error::Bounds("serialized patch size overflow".to_owned()))?;
        if patch.estimate.serialized_json_bytes == size {
            return Ok(size);
        }
        patch.estimate.serialized_json_bytes = size;
    }
    Err(Error::Patch(
        "patch size estimate did not converge".to_owned(),
    ))
}

fn checked_add(left: u64, right: usize) -> Result<u64> {
    let right = u64::try_from(right)
        .map_err(|_| Error::Bounds("patch size estimate overflow".to_owned()))?;
    left.checked_add(right)
        .ok_or_else(|| Error::Bounds("patch size estimate overflow".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_zero_run_reconstructs_page_xor() {
        let mut source = vec![0; PAGE_SIZE];
        source[20_000] = 0x7f;
        let mut target = vec![0; PAGE_SIZE];
        target[100] = 0x41;
        target[50_000] = 0x42;
        let delta = xor_delta(&source, &target);
        let patch = PagePatch {
            index: 0,
            before_len: PAGE_SIZE as u64,
            after_len: PAGE_SIZE as u64,
            encoding: PageEncoding::ZeroRun(encode_zero_runs(&delta).unwrap()),
        };

        let restored = apply_page(&source, &patch).unwrap();
        let mismatch = target
            .iter()
            .zip(&restored)
            .position(|(expected, actual)| expected != actual);
        assert!(
            mismatch.is_none(),
            "first mismatch at {mismatch:?}: expected {:?}, restored {:?}",
            mismatch.map(|index| target[index]),
            mismatch.map(|index| restored[index])
        );
    }
}
