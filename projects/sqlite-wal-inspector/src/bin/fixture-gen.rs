use std::{
    env,
    fs::File,
    io::{self, BufWriter, Write},
    path::PathBuf,
};

const PAGE_SIZE: usize = 4096;
const MAGIC: u32 = 0x377f0682;

fn checksum(bytes: &[u8], mut s1: u32, mut s2: u32) -> (u32, u32) {
    for pair in bytes.as_chunks::<8>().0 {
        s1 = s1
            .wrapping_add(u32::from_le_bytes(pair[..4].try_into().unwrap()))
            .wrapping_add(s2);
        s2 = s2
            .wrapping_add(u32::from_le_bytes(pair[4..].try_into().unwrap()))
            .wrapping_add(s1);
    }
    (s1, s2)
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() < 2 || args.len() > 3 {
        eprintln!(
            "Usage: wal-fixture-gen <output.wal> <frames> [--corrupt|--truncate|--salt-mismatch]"
        );
        std::process::exit(2);
    }
    let path = PathBuf::from(&args[0]);
    let frames: u64 = args[1].parse().expect("frames must be an integer");
    let mode = args.get(2).map(String::as_str).unwrap_or("");
    if !["", "--corrupt", "--truncate", "--salt-mismatch"].contains(&mode) {
        eprintln!("unknown fixture mode: {mode}");
        std::process::exit(2);
    }
    let mut out = BufWriter::new(File::create(path)?);
    let salt1 = 0x1234_5678u32;
    let salt2 = 0x9abc_def0u32;
    let mut header = Vec::with_capacity(32);
    for value in [MAGIC, 3_007_000, PAGE_SIZE as u32, 1, salt1, salt2] {
        header.extend_from_slice(&value.to_be_bytes());
    }
    let sum = checksum(&header, 0, 0);
    header.extend_from_slice(&sum.0.to_be_bytes());
    header.extend_from_slice(&sum.1.to_be_bytes());
    out.write_all(&header)?;
    let mut rolling = sum;
    let mut page = vec![0u8; PAGE_SIZE];
    for frame_no in 1..=frames {
        page.fill((frame_no % 251) as u8);
        let mut frame = Vec::with_capacity(24 + PAGE_SIZE);
        frame.extend_from_slice(&(((frame_no - 1) % 64 + 1) as u32).to_be_bytes());
        frame.extend_from_slice(&(if frame_no % 5 == 0 { 64u32 } else { 0 }).to_be_bytes());
        frame.extend_from_slice(&salt1.to_be_bytes());
        frame.extend_from_slice(
            &(if mode == "--salt-mismatch" && frame_no == frames {
                salt2 ^ 1
            } else {
                salt2
            })
            .to_be_bytes(),
        );
        let mut checksum_input = frame[..8].to_vec();
        checksum_input.extend_from_slice(&page);
        let sum = checksum(&checksum_input, rolling.0, rolling.1);
        frame.extend_from_slice(&sum.0.to_be_bytes());
        frame.extend_from_slice(&sum.1.to_be_bytes());
        frame.extend_from_slice(&page);
        if mode == "--corrupt" && frame_no == frames {
            frame[24 + PAGE_SIZE / 2] ^= 0x80;
        }
        if mode == "--truncate" && frame_no == frames {
            out.write_all(&frame[..frame.len() / 2])?;
            break;
        }
        out.write_all(&frame)?;
        rolling = sum;
    }
    out.flush()
}
