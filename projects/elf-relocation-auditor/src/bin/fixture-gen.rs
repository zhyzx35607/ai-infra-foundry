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
    b[60..62].copy_from_slice(&0u16.to_le_bytes());
    fs::write(dir.join("valid-empty.elf"), b).expect("write valid fixture");
    let mut bad = fs::read(dir.join("valid-empty.elf")).expect("fixture");
    bad[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
    bad[60..62].copy_from_slice(&2u16.to_le_bytes());
    fs::write(dir.join("bad-section-table.elf"), bad).expect("write malformed fixture");
    fs::write(dir.join("unresolved-symbol.elf"), unresolved_fixture())
        .expect("write unresolved fixture");
}

fn unresolved_fixture() -> Vec<u8> {
    let mut b = vec![0u8; 64 + 32 + 9 + 48 + 24 + 5 * 64];
    b[..16].copy_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    b[16..18].copy_from_slice(&1u16.to_le_bytes());
    b[18..20].copy_from_slice(&62u16.to_le_bytes());
    b[20..24].copy_from_slice(&1u32.to_le_bytes());
    let shoff = (64 + 32 + 9 + 48 + 24) as u64;
    b[40..48].copy_from_slice(&shoff.to_le_bytes());
    b[52..54].copy_from_slice(&64u16.to_le_bytes());
    b[58..60].copy_from_slice(&64u16.to_le_bytes());
    b[60..62].copy_from_slice(&5u16.to_le_bytes());
    b[62..64].copy_from_slice(&1u16.to_le_bytes());
    let names = b"\0.shstrtab\0.strtab\0.symtab\0.rela\0";
    b[64..64 + names.len()].copy_from_slice(names);
    let str_off = 64 + names.len();
    b[str_off..str_off + 9].copy_from_slice(b"\0missing\0");
    let sym_off = str_off + 9;
    let rel_off = sym_off + 48;
    let table = shoff as usize;
    // One symbol at index 1 is intentionally undefined. The relocation references it.
    b[sym_off + 24..sym_off + 28].copy_from_slice(&1u32.to_le_bytes());
    b[sym_off + 28] = 0x12;
    b[rel_off..rel_off + 8].copy_from_slice(&0x20u64.to_le_bytes());
    b[rel_off + 8..rel_off + 16].copy_from_slice(&((1u64 << 32) | 1).to_le_bytes());
    let sections = [
        (1u32, 3u32, 64u64, names.len() as u64, 0u32, 0u32, 0u64),
        (11, 3, str_off as u64, 9, 0, 0, 0),
        (19, 2, sym_off as u64, 48, 2, 1, 24),
        (27, 4, rel_off as u64, 24, 3, 1, 24),
    ];
    for (index, (name, typ, off, size, link, info, entsize)) in sections.into_iter().enumerate() {
        let p = table + (index + 1) * 64;
        b[p..p + 4].copy_from_slice(&name.to_le_bytes());
        b[p + 4..p + 8].copy_from_slice(&typ.to_le_bytes());
        b[p + 24..p + 32].copy_from_slice(&off.to_le_bytes());
        b[p + 32..p + 40].copy_from_slice(&size.to_le_bytes());
        b[p + 40..p + 44].copy_from_slice(&link.to_le_bytes());
        b[p + 44..p + 48].copy_from_slice(&info.to_le_bytes());
        b[p + 56..p + 64].copy_from_slice(&entsize.to_le_bytes());
    }
    b
}
