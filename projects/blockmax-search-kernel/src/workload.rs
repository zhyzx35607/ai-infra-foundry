use crate::DocumentInput;

/// Builds a deterministic workload with a high-frequency head and low-frequency tail
/// in each signal-term postings list. This makes block pruning observable while keeping
/// the workload stable for a given seed.
pub fn seeded_workload(
    seed: u64,
    document_count: usize,
    query_count: usize,
) -> Result<(Vec<DocumentInput>, Vec<String>), String> {
    if document_count == 0 {
        return Err("document count must be greater than zero".to_owned());
    }
    if document_count > u32::MAX as usize {
        return Err("document count exceeds the segment format limit".to_owned());
    }

    let signal_count = (document_count / 96).clamp(1, 128);
    let mut random = DeterministicRandom::new(seed);
    let mut head_lengths = Vec::with_capacity(signal_count);
    let mut head_frequencies = Vec::with_capacity(signal_count);
    for _ in 0..signal_count {
        head_lengths.push(11 + random.next_u32() as usize % 10);
        head_frequencies.push(6 + random.next_u32() as usize % 5);
    }

    let mut documents = Vec::with_capacity(document_count);
    let base_group_size = document_count / signal_count;
    let larger_group_count = document_count % signal_count;
    for signal_index in 0..signal_count {
        let group_size = base_group_size + usize::from(signal_index < larger_group_count);
        let signal = format!("signal{signal_index:03}");
        for position_in_group in 0..group_size {
            let term_frequency = if position_in_group < head_lengths[signal_index] {
                head_frequencies[signal_index]
            } else {
                1
            };
            let mut text = String::with_capacity(128);
            for _ in 0..term_frequency {
                text.push_str(&signal);
                text.push(' ');
            }
            let filler_count = 16 - term_frequency;
            for filler_index in 0..filler_count {
                if filler_index > 0 {
                    text.push(' ');
                }
                text.push_str("context");
            }
            documents.push(DocumentInput {
                id: documents.len() as u32,
                text,
            });
        }
    }

    let mut signal_order: Vec<usize> = (0..signal_count).collect();
    for index in (1..signal_order.len()).rev() {
        let swap_index = random.next_u32() as usize % (index + 1);
        signal_order.swap(index, swap_index);
    }
    let queries = (0..query_count)
        .map(|query_index| {
            let signal_index = signal_order[query_index % signal_order.len()];
            format!("signal{signal_index:03}")
        })
        .collect();

    Ok((documents, queries))
}

struct DeterministicRandom {
    state: u64,
}

impl DeterministicRandom {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    fn next_u32(&mut self) -> u32 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 32) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::seeded_workload;

    #[test]
    fn seed_reproduces_documents_and_queries() {
        let first = seeded_workload(731, 300, 12).expect("workload");
        let second = seeded_workload(731, 300, 12).expect("same workload");
        assert_eq!(first.0.len(), second.0.len());
        assert_eq!(first.1, second.1);
        assert_eq!(
            first
                .0
                .iter()
                .map(|document| (&document.id, &document.text))
                .collect::<Vec<_>>(),
            second
                .0
                .iter()
                .map(|document| (&document.id, &document.text))
                .collect::<Vec<_>>()
        );
    }
}
