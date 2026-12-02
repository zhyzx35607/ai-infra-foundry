use std::{env, fs, path::PathBuf};
fn main() {
    let dir = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("fixtures"));
    fs::create_dir_all(&dir).expect("create fixture directory");
    fs::write(dir.join("truncated.elf"), b"\x7fELF\x02\x01").expect("write truncated fixture");
    let mut b = vec![0u8; 64];
    b[..16].copy_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    b[16..18].copy_from_slice(&1u16.to_le_bytes());
    b[18..20].copy_from_slice(&62u16.to_le_bytes());
    b[20..24].copy_from_slice(&1u32.to_le_bytes());
    b[52..54].copy_from_slice(&64u16.to_le_bytes());
    b[58..60].copy_from_slice(&64u16.to_le_bytes());
    b[60..62].copy_from_slice(&1u16.to_le_bytes());
    fs::write(dir.join("valid-empty.elf"), b).expect("write valid fixture");
    let mut bad = fs::read(dir.join("valid-empty.elf")).expect("fixture");
    bad[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
    bad[60..62].copy_from_slice(&2u16.to_le_bytes());
    fs::write(dir.join("bad-section-table.elf"), bad).expect("write malformed fixture");
}
