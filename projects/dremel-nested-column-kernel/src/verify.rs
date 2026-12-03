use crate::assembler::NestedColumnAssembler;

pub type LogicalRow = Option<Vec<Option<i64>>>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct LevelEvent {
    repetition: u32,
    definition: u32,
    value: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub seed: u64,
    pub rows: usize,
    pub page_sizes: Vec<usize>,
    pub events: usize,
}

/// Generate logical rows first, then independently encode their Dremel events.
pub fn verify(seed: u64, row_count: usize, page_sizes: &[usize]) -> Result<VerifyReport, String> {
    if page_sizes.is_empty() || page_sizes.contains(&0) {
        return Err("page sizes must contain positive values".to_owned());
    }

    let expected = generate_rows(seed, row_count);
    let events = encode_logical_rows(&expected);
    let (repetitions, definitions, physical_values) = split_events(&events);

    for &page_size in page_sizes {
        let mut assembler = NestedColumnAssembler::new();
        let mut level_start = 0usize;
        let mut value_start = 0usize;

        while level_start < repetitions.len() {
            let level_end = repetitions.len().min(level_start.saturating_add(page_size));
            let page_values = definitions[level_start..level_end]
                .iter()
                .filter(|&&definition| definition == 3)
                .count();
            let value_end = value_start
                .checked_add(page_values)
                .ok_or_else(|| "physical value index overflow".to_owned())?;
            assembler
                .push_page(
                    &repetitions[level_start..level_end],
                    &definitions[level_start..level_end],
                    &physical_values[value_start..value_end],
                )
                .map_err(|error| format!("page size {page_size}: {error}"))?;
            level_start = level_end;
            value_start = value_end;
        }

        let actual = assembler
            .finish()
            .map_err(|error| format!("page size {page_size}: {error}"))?
            .logical_rows()
            .map_err(|error| format!("page size {page_size}: {error}"))?;
        if actual != expected {
            let mismatch = actual
                .iter()
                .zip(&expected)
                .position(|(actual_row, expected_row)| actual_row != expected_row)
                .unwrap_or(actual.len().min(expected.len()));
            return Err(format!(
                "page size {page_size}: reconstructed rows differ at row {mismatch} (expected {}, got {})",
                expected.len(),
                actual.len()
            ));
        }
        if value_start != physical_values.len() {
            return Err(format!(
                "page size {page_size}: consumed {value_start} of {} physical values",
                physical_values.len()
            ));
        }
    }

    verify_malformed_levels_are_rejected()?;

    Ok(VerifyReport {
        seed,
        rows: row_count,
        page_sizes: page_sizes.to_vec(),
        events: events.len(),
    })
}

fn generate_rows(seed: u64, row_count: usize) -> Vec<LogicalRow> {
    let mut random = XorShift64::new(seed);
    let mut rows = Vec::with_capacity(row_count);
    for _ in 0..row_count {
        match random.next() % 10 {
            0..=1 => rows.push(None),
            2..=3 => rows.push(Some(Vec::new())),
            _ => {
                let length = 1 + (random.next() % 4) as usize;
                let mut values = Vec::with_capacity(length);
                for _ in 0..length {
                    if random.next() & 3 == 0 {
                        values.push(None);
                    } else {
                        let bits = random.next();
                        values.push(Some(bits as i64));
                    }
                }
                rows.push(Some(values));
            }
        }
    }
    rows
}

fn encode_logical_rows(rows: &[LogicalRow]) -> Vec<LevelEvent> {
    let mut events = Vec::new();
    for row in rows {
        match row {
            None => events.push(LevelEvent {
                repetition: 0,
                definition: 0,
                value: None,
            }),
            Some(values) if values.is_empty() => events.push(LevelEvent {
                repetition: 0,
                definition: 1,
                value: None,
            }),
            Some(values) => {
                for (index, value) in values.iter().enumerate() {
                    events.push(LevelEvent {
                        repetition: u32::from(index != 0),
                        definition: if value.is_some() { 3 } else { 2 },
                        value: *value,
                    });
                }
            }
        }
    }
    events
}

fn split_events(events: &[LevelEvent]) -> (Vec<u32>, Vec<u32>, Vec<i64>) {
    let mut repetitions = Vec::with_capacity(events.len());
    let mut definitions = Vec::with_capacity(events.len());
    let mut values = Vec::new();
    for event in events {
        repetitions.push(event.repetition);
        definitions.push(event.definition);
        if let Some(value) = event.value {
            values.push(value);
        }
    }
    (repetitions, definitions, values)
}

fn verify_malformed_levels_are_rejected() -> Result<(), String> {
    let malformed = [
        (&[1_u32][..], &[3_u32][..], &[9_i64][..]),
        (&[0_u32][..], &[4_u32][..], &[][..]),
        (&[0_u32, 0][..], &[0_u32][..], &[][..]),
        (&[0_u32][..], &[3_u32][..], &[][..]),
    ];
    for (repetitions, definitions, values) in malformed {
        let mut assembler = NestedColumnAssembler::new();
        if assembler
            .push_page(repetitions, definitions, values)
            .is_ok()
        {
            return Err(format!(
                "malformed levels were accepted: repetitions={repetitions:?}, definitions={definitions:?}"
            ));
        }
    }
    Ok(())
}

struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    fn new(seed: u64) -> Self {
        let state = if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        };
        Self { state }
    }

    fn next(&mut self) -> u64 {
        let mut value = self.state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.state = value;
        value
    }
}

#[cfg(test)]
mod tests {
    use super::verify;

    #[test]
    fn seeded_rows_survive_single_event_pages() {
        verify(166, 128, &[1, 7]).unwrap();
    }
}
