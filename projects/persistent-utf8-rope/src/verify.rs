use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use persistent_utf8_rope::{
    copied_bytes, reset_copied_bytes, Edit, Metrics, Position, Rope, Transaction, Unit,
};

const INSERTIONS: [&str; 9] = ["", "x", "🙂", "é", "\n", "λ🧭", "漢字", "x\n🙂", "\r\n"];
const VERIFY_LIMIT: usize = 112;

pub(super) fn run(seed: u64, edits: usize) -> Result<(), String> {
    verify_boundary_errors()?;
    verify_multi_edit_transaction()?;

    let mut rng = Rng::new(seed);
    let mut expected = String::from("agent🙂\nedit café\nUTF-16 🧭");
    let mut current = Rope::new(&expected);
    let initial = current.snapshot();
    let initial_text = expected.clone();
    let mut retained = Vec::new();
    retained.push((initial, initial_text));

    for edit_number in 0..edits {
        let boundaries = char_boundaries(&expected);
        let (range, replacement) = if expected.len() > VERIFY_LIMIT {
            let cut = expected.len().saturating_sub(48);
            let start = boundaries
                .iter()
                .copied()
                .find(|offset| *offset >= cut)
                .unwrap_or(expected.len());
            (start..expected.len(), String::new())
        } else {
            let start_index = rng.index(boundaries.len());
            let start = boundaries[start_index];
            let should_replace = rng.index(4) == 0 && start_index + 1 < boundaries.len();
            let end = if should_replace {
                boundaries[(start_index + 1 + rng.index(3)).min(boundaries.len() - 1)]
            } else {
                start
            };
            let replacement = INSERTIONS[rng.index(INSERTIONS.len())].to_owned();
            (start..end, replacement)
        };

        let edit = Edit {
            range: range.clone(),
            replacement: replacement.clone(),
        };
        let old_snapshot = current.snapshot();
        let next_snapshot = Transaction::apply(&old_snapshot, &[edit])
            .map_err(|error| format!("edit {edit_number} rejected: {error}"))?;
        expected.replace_range(range, &replacement);
        current = next_snapshot.rope().clone();

        let actual = current.to_string();
        if actual != expected {
            return Err(format!("document mismatch after edit {edit_number}"));
        }
        check_metrics(&current, &expected, edit_number)?;
        check_all_coordinates(&current, &expected, edit_number)?;

        if edit_number % 251 == 0 {
            retained.push((current.snapshot(), expected.clone()));
        }
    }

    for (index, (snapshot, snapshot_text)) in retained.iter().enumerate() {
        if snapshot.rope().to_string() != *snapshot_text {
            return Err(format!("retained snapshot {index} changed"));
        }
        check_metrics(snapshot.rope(), snapshot_text, edits)?;
        check_all_coordinates(snapshot.rope(), snapshot_text, edits)?;
    }

    println!(
        "verified edits={edits} seed={seed} bytes={} scalars={} utf16_units={} newlines={} height={} retained_snapshots={}",
        current.metrics().bytes,
        current.metrics().scalars,
        current.metrics().utf16_units,
        current.metrics().newlines,
        current.metrics().height,
        retained.len()
    );
    Ok(())
}

pub(super) fn benchmark(
    seed: u64,
    edits: usize,
    allocations: &AtomicU64,
    allocated_bytes: &AtomicU64,
) -> Result<(), String> {
    let mut initial = String::with_capacity(512 * 1024);
    for _ in 0..12_000 {
        initial.push_str("alpha🙂\nβeta\n");
    }
    let mut rope = Rope::new(&initial);
    let mut rng = Rng::new(seed);

    allocations.store(0, Ordering::Relaxed);
    allocated_bytes.store(0, Ordering::Relaxed);
    reset_copied_bytes();
    let started = Instant::now();
    for _ in 0..edits {
        let scalar_count = rope.metrics().scalars;
        let start_scalar = rng.index(scalar_count + 1);
        if scalar_count == 0 || rng.index(2) == 0 {
            let byte = rope
                .unit_to_byte(start_scalar, Unit::Scalar)
                .map_err(|error| format!("benchmark insert coordinate failed: {error}"))?;
            let text = INSERTIONS[1 + rng.index(INSERTIONS.len() - 1)];
            rope = rope
                .insert(byte, text)
                .map_err(|error| format!("benchmark insert failed: {error}"))?;
        } else {
            let start_scalar = start_scalar.min(scalar_count - 1);
            let end_scalar = (start_scalar + 1 + rng.index(8)).min(scalar_count);
            let start = rope
                .unit_to_byte(start_scalar, Unit::Scalar)
                .map_err(|error| format!("benchmark start coordinate failed: {error}"))?;
            let end = rope
                .unit_to_byte(end_scalar, Unit::Scalar)
                .map_err(|error| format!("benchmark end coordinate failed: {error}"))?;
            rope = rope
                .delete(start..end)
                .map_err(|error| format!("benchmark delete failed: {error}"))?;
        }
    }
    let elapsed = started.elapsed();
    let metrics = rope.metrics();
    println!(
        "benchmark edits={edits} seed={seed} allocations={} allocated_bytes={} copied_bytes={} bytes={} height={} elapsed_ms={}",
        allocations.load(Ordering::Relaxed),
        allocated_bytes.load(Ordering::Relaxed),
        copied_bytes(),
        metrics.bytes,
        metrics.height,
        elapsed.as_millis()
    );
    Ok(())
}

fn verify_boundary_errors() -> Result<(), String> {
    let rope = Rope::new("a🙂b\né");
    if rope.byte_to_unit(2, Unit::Utf16).is_ok() {
        return Err("byte offset inside a supplementary scalar was accepted".to_owned());
    }
    if rope.unit_to_byte(2, Unit::Utf16).is_ok() {
        return Err("UTF-16 offset inside a surrogate pair was accepted".to_owned());
    }
    if rope
        .position_to_byte(Position {
            line: 0,
            character: 2,
        })
        .is_ok()
    {
        return Err("LSP position inside a surrogate pair was accepted".to_owned());
    }
    if rope
        .byte_to_unit(rope.metrics().bytes + 1, Unit::Byte)
        .is_ok()
    {
        return Err("out-of-range byte coordinate was accepted".to_owned());
    }
    Ok(())
}

fn verify_multi_edit_transaction() -> Result<(), String> {
    let original = String::from("a🙂b\nc中d");
    let rope = Rope::new(&original);
    let snapshot = rope.snapshot();
    let edits = [
        Edit {
            range: 1..5,
            replacement: "🌱".to_owned(),
        },
        Edit {
            range: 8..11,
            replacement: "😀".to_owned(),
        },
    ];
    let updated = Transaction::apply(&snapshot, &edits)
        .map_err(|error| format!("valid multi-edit transaction failed: {error}"))?;
    if updated.rope().to_string() != "a🌱b\nc😀d" {
        return Err("multi-edit transaction produced the wrong document".to_owned());
    }
    if snapshot.rope().to_string() != original {
        return Err("multi-edit transaction mutated its source snapshot".to_owned());
    }

    let overlapping = [
        Edit {
            range: 1..5,
            replacement: String::new(),
        },
        Edit {
            range: 4..7,
            replacement: String::new(),
        },
    ];
    if Transaction::apply(&snapshot, &overlapping).is_ok() {
        return Err("overlapping transaction was accepted".to_owned());
    }
    if snapshot.rope().to_string() != original {
        return Err("rejected transaction mutated its source snapshot".to_owned());
    }
    check_all_coordinates(&rope, &original, 0)
}

fn check_metrics(rope: &Rope, expected: &str, edit_number: usize) -> Result<(), String> {
    let metrics: Metrics = rope.metrics();
    let expected_scalars = expected.chars().count();
    let expected_utf16: usize = expected.chars().map(char::len_utf16).sum();
    let expected_newlines = expected.bytes().filter(|byte| *byte == b'\n').count();
    if metrics.bytes != expected.len()
        || metrics.scalars != expected_scalars
        || metrics.utf16_units != expected_utf16
        || metrics.newlines != expected_newlines
    {
        return Err(format!("cached metrics mismatch after edit {edit_number}"));
    }
    Ok(())
}

fn check_all_coordinates(rope: &Rope, expected: &str, edit_number: usize) -> Result<(), String> {
    let mut boundaries = char_boundaries(expected);
    if boundaries.last().copied() != Some(expected.len()) {
        boundaries.push(expected.len());
    }
    for byte in boundaries {
        let prefix = &expected[..byte];
        for (unit, expected_offset) in [
            (Unit::Byte, byte),
            (Unit::Scalar, prefix.chars().count()),
            (Unit::Utf16, prefix.chars().map(char::len_utf16).sum()),
        ] {
            let actual_offset = rope.byte_to_unit(byte, unit).map_err(|error| {
                format!("byte-to-{unit:?} failed at edit {edit_number}: {error}")
            })?;
            if actual_offset != expected_offset {
                return Err(format!("byte-to-{unit:?} mismatch at edit {edit_number}"));
            }
            let actual_byte = rope.unit_to_byte(expected_offset, unit).map_err(|error| {
                format!("{unit:?}-to-byte failed at edit {edit_number}: {error}")
            })?;
            if actual_byte != byte {
                return Err(format!("{unit:?}-to-byte mismatch at edit {edit_number}"));
            }
        }

        if let Some(expected_position) = position_at(expected, byte) {
            let actual_position = rope.byte_to_position(byte).map_err(|error| {
                format!("byte-to-position failed at edit {edit_number}: {error}")
            })?;
            if actual_position != expected_position {
                return Err(format!("byte-to-position mismatch at edit {edit_number}"));
            }
            let actual_byte = rope.position_to_byte(expected_position).map_err(|error| {
                format!("position-to-byte failed at edit {edit_number}: {error}")
            })?;
            if actual_byte != byte {
                return Err(format!("position-to-byte mismatch at edit {edit_number}"));
            }
        }
    }
    Ok(())
}

fn char_boundaries(text: &str) -> Vec<usize> {
    let mut boundaries: Vec<_> = text.char_indices().map(|(offset, _)| offset).collect();
    if boundaries.last().copied() != Some(text.len()) {
        boundaries.push(text.len());
    }
    boundaries
}

fn position_at(text: &str, byte: usize) -> Option<Position> {
    if byte > 0
        && text.as_bytes().get(byte - 1) == Some(&b'\r')
        && text.as_bytes().get(byte) == Some(&b'\n')
    {
        return None;
    }
    let prefix = &text[..byte];
    let line = prefix
        .bytes()
        .filter(|character| *character == b'\n')
        .count();
    let line_start = prefix.rfind('\n').map_or(0, |newline| newline + 1);
    let character = prefix[line_start..].chars().map(char::len_utf16).sum();
    Some(Position { line, character })
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn index(&mut self, length: usize) -> usize {
        (self.next() as usize) % length
    }
}
