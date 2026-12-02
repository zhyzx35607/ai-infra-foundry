use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub file_size: u64,
    pub page_size: u64,
    pub address_space_budget: u64,
    pub io_alignment: u64,
    pub min_window: u64,
    pub max_window: u64,
    pub sequential_bytes: u64,
    #[serde(default)]
    pub sampled_accesses: Vec<Sample>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Sample { pub offset: u64, pub length: u64 }

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WindowLayout { pub file_offset: u64, pub mapping_length: u64, pub aligned_base: u64, pub data_offset: u64 }

#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub window_size: u64,
    pub feasible: bool,
    pub remaps: Option<u64>,
    pub mapped_byte_peak: Option<u64>,
    pub boundary_crossings: Option<u64>,
    pub io_overhead_bytes: Option<u64>,
    pub diagnostic: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Recommendation { pub selected: Option<Candidate>, pub candidates: Vec<Candidate> }

#[derive(Clone, Debug, PartialEq)]
pub enum PlannerError { ZeroPageSize, ZeroIoAlignment, InvalidWindowRange, OffsetOutOfFile, RangeOutOfFile, ArithmeticOverflow }

impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{:?}", self) }
}
impl std::error::Error for PlannerError {}

pub fn layout(offset: u64, length: u64, file_size: u64, page_size: u64) -> Result<WindowLayout, PlannerError> {
    if page_size == 0 { return Err(PlannerError::ZeroPageSize); }
    if offset > file_size { return Err(PlannerError::OffsetOutOfFile); }
    let end = offset.checked_add(length).ok_or(PlannerError::ArithmeticOverflow)?;
    if end > file_size { return Err(PlannerError::RangeOutOfFile); }
    let aligned_base = offset / page_size * page_size;
    let data_offset = offset - aligned_base;
    let mapping_length = data_offset.checked_add(length).ok_or(PlannerError::ArithmeticOverflow)?;
    Ok(WindowLayout { file_offset: offset, mapping_length, aligned_base, data_offset })
}

fn ceil_div(n: u64, d: u64) -> Result<u64, PlannerError> {
    if d == 0 { return Err(PlannerError::ZeroIoAlignment); }
    if n == 0 { Ok(0) } else { Ok(1 + (n - 1) / d) }
}

fn assess(w: &Workload, window: u64) -> Result<Candidate, PlannerError> {
    if window == 0 { return Err(PlannerError::InvalidWindowRange); }
    if w.page_size == 0 { return Err(PlannerError::ZeroPageSize); }
    if w.io_alignment == 0 { return Err(PlannerError::ZeroIoAlignment); }
    let rounded = ceil_div(window, w.page_size)?.checked_mul(w.page_size).ok_or(PlannerError::ArithmeticOverflow)?;
    if rounded > w.address_space_budget {
        return Ok(Candidate { window_size: window, feasible: false, remaps: None, mapped_byte_peak: None, boundary_crossings: None, io_overhead_bytes: None, diagnostic: Some("aligned mapping exceeds address-space budget".into()) });
    }
    if w.file_size == 0 && (!w.sampled_accesses.is_empty() || w.sequential_bytes > 0) {
        return Ok(Candidate { window_size: window, feasible: false, remaps: None, mapped_byte_peak: None, boundary_crossings: None, io_overhead_bytes: None, diagnostic: Some("nonempty access requested for empty file".into()) });
    }
    let seq = w.sequential_bytes.min(w.file_size);
    let seq_windows = ceil_div(seq, window)?;
    let mut remaps = seq_windows;
    let mut crossings = 0u64;
    for s in &w.sampled_accesses {
        let end = s.offset.checked_add(s.length).ok_or(PlannerError::ArithmeticOverflow)?;
        if end > w.file_size { return Err(PlannerError::RangeOutOfFile); }
        if s.length == 0 { continue; }
        let first = s.offset / window;
        let last = (end - 1) / window;
        let touched = last.checked_sub(first).and_then(|v| v.checked_add(1)).ok_or(PlannerError::ArithmeticOverflow)?;
        remaps = remaps.checked_add(touched).ok_or(PlannerError::ArithmeticOverflow)?;
        crossings = crossings.checked_add(touched - 1).ok_or(PlannerError::ArithmeticOverflow)?;
    }
    let mut io_overhead = 0u64;
    for s in &w.sampled_accesses {
        if s.length == 0 { continue; }
        let start = s.offset / w.io_alignment * w.io_alignment;
        let end = s.offset.checked_add(s.length).ok_or(PlannerError::ArithmeticOverflow)?;
        let aligned_end = ceil_div(end, w.io_alignment)?.checked_mul(w.io_alignment).ok_or(PlannerError::ArithmeticOverflow)?;
        let aligned_len = aligned_end.checked_sub(start).ok_or(PlannerError::ArithmeticOverflow)?;
        io_overhead = io_overhead.checked_add(aligned_len.saturating_sub(s.length)).ok_or(PlannerError::ArithmeticOverflow)?;
    }
    let sequential_io = ceil_div(seq, w.io_alignment)?.checked_mul(w.io_alignment).ok_or(PlannerError::ArithmeticOverflow)?.saturating_sub(seq);
    io_overhead = io_overhead.checked_add(sequential_io).ok_or(PlannerError::ArithmeticOverflow)?;
    Ok(Candidate { window_size: window, feasible: true, remaps: Some(remaps), mapped_byte_peak: Some(rounded), boundary_crossings: Some(crossings), io_overhead_bytes: Some(io_overhead), diagnostic: None })
}

pub fn plan(w: &Workload) -> Result<Recommendation, PlannerError> {
    if w.page_size == 0 { return Err(PlannerError::ZeroPageSize); }
    if w.io_alignment == 0 { return Err(PlannerError::ZeroIoAlignment); }
    if w.min_window == 0 || w.max_window < w.min_window { return Err(PlannerError::InvalidWindowRange); }
    let step = w.page_size;
    let start = ceil_div(w.min_window, step)?.checked_mul(step).ok_or(PlannerError::ArithmeticOverflow)?;
    let mut candidates = Vec::new();
    if start <= w.max_window {
        let mut size = start;
        loop {
            candidates.push(assess(w, size)?);
            match size.checked_add(step) { Some(next) if next <= w.max_window => size = next, _ => break }
        }
    }
    let selected = candidates.iter().filter(|c| c.feasible).min_by(|a,b| {
        (a.remaps.unwrap_or(u64::MAX), a.boundary_crossings.unwrap_or(u64::MAX), a.window_size)
            .cmp(&(b.remaps.unwrap_or(u64::MAX), b.boundary_crossings.unwrap_or(u64::MAX), b.window_size))
    }).cloned();
    Ok(Recommendation { selected, candidates })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workload() -> Workload { Workload { file_size: 10_000, page_size: 3000, address_space_budget: 9000, io_alignment: 512, min_window: 3000, max_window: 9000, sequential_bytes: 8000, sampled_accesses: vec![Sample { offset: 2999, length: 5 }] } }
    #[test]
    fn non_power_page_and_unaligned_offset_have_correct_layout() {
        assert_eq!(layout(6001, 10, 9000, 3000).unwrap(), WindowLayout { file_offset: 6001, mapping_length: 11, aligned_base: 6000, data_offset: 1 });
    }
    #[test]
    fn plans_constraints_and_seedless_sample_trace_deterministically() {
        let w = workload(); let a = plan(&w).unwrap(); let b = plan(&w).unwrap();
        assert_eq!(serde_json::to_vec(&a).unwrap(), serde_json::to_vec(&b).unwrap());
        assert_eq!(a.selected.as_ref().unwrap().window_size, 9000);
        assert!(a.candidates.iter().all(|c| c.mapped_byte_peak.unwrap_or(0) <= w.address_space_budget));
    }
    #[test]
    fn handles_empty_ranges_and_reports_overflow() {
        assert_eq!(layout(0, 0, 0, 4096).unwrap().mapping_length, 0);
        assert_eq!(layout(u64::MAX, 2, u64::MAX, 1), Err(PlannerError::ArithmeticOverflow));
        let mut w = workload(); w.file_size = 0; w.sequential_bytes = 0; w.sampled_accesses.clear();
        assert!(plan(&w).unwrap().selected.is_some());
    }
}
