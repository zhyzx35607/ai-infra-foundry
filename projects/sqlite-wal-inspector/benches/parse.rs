use sqlite_wal_inspector::inspect;
use std::io::{self, Read};
use std::time::Instant;

struct WalStream {
    header: Vec<u8>,
    page: Vec<u8>,
    salt_bytes: [u8; 8],
    frames_left: u64,
    rolling: (u32, u32),
    frame: Vec<u8>,
    header_offset: usize,
    frame_offset: usize,
}

impl Read for WalStream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.header_offset < self.header.len() {
            let count = output.len().min(self.header.len() - self.header_offset);
            output[..count]
                .copy_from_slice(&self.header[self.header_offset..self.header_offset + count]);
            self.header_offset += count;
            return Ok(count);
        }
        if self.frames_left == 0 {
            return Ok(0);
        }
        if self.frame_offset == 0 {
            let page_number = (262_144 - self.frames_left + 1) as u32;
            let commit_pages = if self.frames_left == 1 { 64u32 } else { 0 };
            let mut input = page_number.to_be_bytes().to_vec();
            input.extend_from_slice(&commit_pages.to_be_bytes());
            input.extend_from_slice(&self.page);
            self.rolling = checksum(&input, self.rolling.0, self.rolling.1);
            self.frame.clear();
            self.frame.extend_from_slice(&page_number.to_be_bytes());
            self.frame.extend_from_slice(&commit_pages.to_be_bytes());
            self.frame.extend_from_slice(&self.salt_bytes);
            self.frame.extend_from_slice(&self.rolling.0.to_be_bytes());
            self.frame.extend_from_slice(&self.rolling.1.to_be_bytes());
            self.frame.extend_from_slice(&self.page);
        }
        let count = output.len().min(self.frame.len() - self.frame_offset);
        output[..count].copy_from_slice(&self.frame[self.frame_offset..self.frame_offset + count]);
        self.frame_offset += count;
        if self.frame_offset == self.frame.len() {
            self.frame_offset = 0;
            self.frames_left -= 1;
        }
        Ok(count)
    }
}

fn checksum(bytes: &[u8], mut a: u32, mut b: u32) -> (u32, u32) {
    for pair in bytes.as_chunks::<8>().0 {
        a = a
            .wrapping_add(u32::from_le_bytes(pair[..4].try_into().unwrap()))
            .wrapping_add(b);
        b = b
            .wrapping_add(u32::from_le_bytes(pair[4..].try_into().unwrap()))
            .wrapping_add(a);
    }
    (a, b)
}

fn main() {
    let mut header = Vec::new();
    for word in [0x377f0682u32, 3_007_000, 4096, 1, 11, 12] {
        header.extend_from_slice(&word.to_be_bytes());
    }
    let rolling = checksum(&header, 0, 0);
    header.extend_from_slice(&rolling.0.to_be_bytes());
    header.extend_from_slice(&rolling.1.to_be_bytes());
    let stream = WalStream {
        header,
        page: vec![0x55; 4096],
        salt_bytes: [0, 0, 0, 11, 0, 0, 0, 12],
        frames_left: 262_144,
        rolling,
        frame: Vec::with_capacity(24 + 4096),
        header_offset: 0,
        frame_offset: 0,
    };
    let start = Instant::now();
    let report = inspect(stream).unwrap();
    println!(
        "{} frames parsed in {:?}",
        report.valid_frames,
        start.elapsed()
    );
}
