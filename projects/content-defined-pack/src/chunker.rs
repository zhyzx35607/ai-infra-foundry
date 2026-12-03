use std::io::{self, Read};

const WINDOW_SIZE: usize = 64;
const ROLLING_BASE: u64 = 0x9e37_79b1_85eb_ca87;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkConfig {
    pub min_size: usize,
    pub target_size: usize,
    pub max_size: usize,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            min_size: 16 * 1024,
            target_size: 64 * 1024,
            max_size: 256 * 1024,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Chunker {
    config: ChunkConfig,
    outgoing_factor: u64,
    boundary_interval: usize,
}

impl Chunker {
    pub fn new(config: ChunkConfig) -> Result<Self, String> {
        if config.min_size == 0 || config.target_size == 0 || config.max_size == 0 {
            return Err("chunk sizes must be nonzero".into());
        }
        if config.min_size > config.target_size || config.target_size > config.max_size {
            return Err("chunk sizes must satisfy min_size <= target_size <= max_size".into());
        }

        let outgoing_factor =
            (0..WINDOW_SIZE).fold(1u64, |factor, _| factor.wrapping_mul(ROLLING_BASE));
        Ok(Self {
            config,
            outgoing_factor,
            boundary_interval: config.target_size - config.min_size,
        })
    }

    pub fn config(&self) -> ChunkConfig {
        self.config
    }

    pub fn split_reader<R: Read>(
        &self,
        reader: R,
        read_buffer_size: usize,
    ) -> io::Result<Vec<Vec<u8>>> {
        let mut chunks = Vec::new();
        self.for_each_chunk_reader(reader, read_buffer_size, |chunk| {
            chunks.push(chunk);
            Ok(())
        })?;
        Ok(chunks)
    }

    pub fn for_each_chunk_reader<R, F>(
        &self,
        mut reader: R,
        read_buffer_size: usize,
        mut on_chunk: F,
    ) -> io::Result<()>
    where
        R: Read,
        F: FnMut(Vec<u8>) -> io::Result<()>,
    {
        if read_buffer_size == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read_buffer_size must be nonzero",
            ));
        }

        let mut input = vec![0; read_buffer_size];
        let mut window = [0u8; WINDOW_SIZE];
        let mut window_cursor = 0usize;
        let mut window_len = 0usize;
        let mut fingerprint = 0u64;
        let mut current = Vec::with_capacity(
            self.config
                .target_size
                .min(self.config.max_size)
                .min(64 * 1024),
        );

        loop {
            let read = match reader.read(&mut input) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };

            for &byte in &input[..read] {
                let incoming = u64::from(byte) + 1;
                if window_len < WINDOW_SIZE {
                    fingerprint = fingerprint
                        .wrapping_mul(ROLLING_BASE)
                        .wrapping_add(incoming);
                    window_len += 1;
                } else {
                    let outgoing = u64::from(window[window_cursor]) + 1;
                    fingerprint = fingerprint
                        .wrapping_mul(ROLLING_BASE)
                        .wrapping_add(incoming)
                        .wrapping_sub(outgoing.wrapping_mul(self.outgoing_factor));
                }
                window[window_cursor] = byte;
                window_cursor = (window_cursor + 1) % WINDOW_SIZE;

                current.push(byte);
                let length = current.len();
                let boundary_due = length >= self.config.min_size
                    && (self.boundary_interval == 0
                        || fingerprint.is_multiple_of(self.boundary_interval as u64));
                if boundary_due || length == self.config.max_size {
                    on_chunk(std::mem::take(&mut current))?;
                    current = Vec::with_capacity(
                        self.config
                            .target_size
                            .min(self.config.max_size)
                            .min(64 * 1024),
                    );
                }
            }
        }

        if !current.is_empty() {
            on_chunk(current)?;
        }
        Ok(())
    }

    pub fn split_bytes(&self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.split_reader(bytes, 8192)
            .expect("slice reads cannot fail")
    }
}

#[cfg(test)]
mod tests {
    use super::{ChunkConfig, Chunker};
    use std::io::Cursor;

    fn test_chunker() -> Chunker {
        Chunker::new(ChunkConfig {
            min_size: 256,
            target_size: 768,
            max_size: 1536,
        })
        .unwrap()
    }

    fn data(size: usize) -> Vec<u8> {
        let mut state = 0x1808_5eedu32;
        (0..size)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    #[test]
    fn boundaries_do_not_depend_on_read_segmentation() {
        let chunker = test_chunker();
        let input = data(150_000);
        let expected = chunker.split_reader(Cursor::new(&input), 1).unwrap();
        for read_size in [7, 31, 512, 4096, 32_768] {
            assert_eq!(
                expected,
                chunker
                    .split_reader(Cursor::new(&input), read_size)
                    .unwrap()
            );
        }
    }

    #[test]
    fn chunks_obey_configured_bounds_and_empty_input_has_no_chunks() {
        let chunker = test_chunker();
        assert!(chunker.split_bytes(&[]).is_empty());
        let chunks = chunker.split_bytes(&data(50_000));
        assert!(chunks
            .iter()
            .all(|chunk| (256..=1536).contains(&chunk.len())));
        assert_eq!(chunks.concat().len(), 50_000);
    }

    #[test]
    fn insertion_resynchronizes_rolling_boundaries() {
        let chunker = test_chunker();
        let original = data(250_000);
        let original_chunks = chunker.split_bytes(&original);
        let insertion_point = 93_517;
        let mut changed = original.clone();
        changed.splice(insertion_point..insertion_point, [0x91; 37]);
        let changed_chunks = chunker.split_bytes(&changed);

        let mut matched_suffix_bytes = 0usize;
        for (left, right) in original_chunks
            .iter()
            .rev()
            .zip(changed_chunks.iter().rev())
        {
            if left != right {
                break;
            }
            matched_suffix_bytes += left.len();
        }
        assert!(matched_suffix_bytes > original.len() / 2);
    }

    #[test]
    fn invalid_sizes_and_zero_read_buffer_are_rejected() {
        assert!(Chunker::new(ChunkConfig {
            min_size: 0,
            target_size: 1,
            max_size: 1,
        })
        .is_err());
        assert!(Chunker::new(ChunkConfig {
            min_size: 5,
            target_size: 4,
            max_size: 6,
        })
        .is_err());
        assert!(test_chunker().split_reader(Cursor::new([]), 0).is_err());
    }
}
