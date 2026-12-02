use std::{env, fs, path::PathBuf};

fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn field(out: &mut Vec<u8>, last: &mut i16, id: i16, ty: u8) {
    let delta = id - *last;
    assert!((1..=15).contains(&delta));
    out.push(((delta as u8) << 4) | ty);
    *last = id;
}

fn fixture(chunk_offset: u64, chunk_len: u64, page_index: bool) -> Vec<u8> {
    // FileMetaData.row_groups -> RowGroup.columns -> ColumnChunk.meta_data.
    let mut metadata = Vec::new();
    let mut top = 0;
    field(&mut metadata, &mut top, 4, 9);
    metadata.push(0x1c); // one struct
    let mut row = 0;
    field(&mut metadata, &mut row, 1, 9);
    metadata.push(0x1c);
    let mut col = 0;
    field(&mut metadata, &mut col, 3, 12);
    let mut meta = 0;
    field(&mut metadata, &mut meta, 3, 6);
    varint(chunk_len << 1, &mut metadata);
    field(&mut metadata, &mut meta, 5, 6);
    varint(chunk_len << 1, &mut metadata);
    field(&mut metadata, &mut meta, 9, 6);
    varint(chunk_offset << 1, &mut metadata);
    metadata.push(0); // end ColumnMetaData
    if page_index {
        field(&mut metadata, &mut col, 4, 6);
        varint(120, &mut metadata); // offset 60
        field(&mut metadata, &mut col, 5, 6);
        varint(40, &mut metadata); // length 20
    }
    metadata.push(0);
    metadata.push(0);
    metadata.push(0);
    let mut bytes = b"PAR1".to_vec();
    let page = [0x15, 0x02, 0x15, 0x02, 0x15, 0x00, 0x15, 0x00, 0x00];
    if chunk_offset >= 4 {
        bytes.extend_from_slice(&vec![0; chunk_offset.saturating_sub(4) as usize]);
    }
    bytes.extend_from_slice(&page);
    bytes.push(0);
    bytes.extend_from_slice(&metadata);
    bytes.extend_from_slice(&(metadata.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"PAR1");
    bytes
}

fn main() {
    let mut args = env::args_os().skip(1);
    let output = PathBuf::from(
        args.next()
            .expect("usage: fixture-gen <output> [bad-range]"),
    );
    let mode = args.next();
    let bad = mode.is_some();
    let index = mode.as_deref() == Some(std::ffi::OsStr::new("page-index"));
    let bytes = fixture(4, if bad && !index { 64 } else { 10 }, index);
    fs::write(output, bytes).expect("write fixture");
}
