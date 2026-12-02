use std::io::{Cursor, ErrorKind};
use tensor_checkpoint_container::{Limits, Reader, Writer};

fn build(order: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new(), Limits::default()).unwrap();
    for (name, payload) in order {
        writer
            .add_tensor(
                name,
                "u8",
                &[payload.len() as u64],
                payload.len() as u64,
                *payload,
            )
            .unwrap();
    }
    writer.finish().unwrap()
}

fn indexed_names(archive: &[u8]) -> Vec<String> {
    let footer = archive.len() - 28;
    let offset = u64::from_le_bytes(archive[footer + 8..footer + 16].try_into().unwrap()) as usize;
    let index = &archive[offset..footer];
    let count = u32::from_le_bytes(index[8..12].try_into().unwrap());
    let mut names = Vec::new();
    let mut cursor = 12;
    for _ in 0..count {
        let name_len = u16::from_le_bytes(index[cursor..cursor + 2].try_into().unwrap()) as usize;
        let dtype_len =
            u16::from_le_bytes(index[cursor + 2..cursor + 4].try_into().unwrap()) as usize;
        let rank = u16::from_le_bytes(index[cursor + 4..cursor + 6].try_into().unwrap()) as usize;
        cursor += 6;
        names.push(
            std::str::from_utf8(&index[cursor..cursor + name_len])
                .unwrap()
                .to_owned(),
        );
        cursor += name_len + dtype_len + rank * 8 + 20;
    }
    names
}

#[test]
fn deterministic_index_selective_range_and_verification() {
    let one = build(&[("z", b"uvwxyz"), ("a", b"1234")]);
    let two = build(&[("a", b"1234"), ("z", b"uvwxyz")]);
    assert_eq!(indexed_names(&one), ["a", "z"]);
    assert_eq!(indexed_names(&two), ["a", "z"]);

    let mut reader = Reader::open(Cursor::new(one), Limits::default()).unwrap();
    assert_eq!(
        reader
            .entries()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "z"]
    );
    let mut range = Vec::new();
    reader.extract_range_to("z", 2, 3, &mut range).unwrap();
    assert_eq!(range, b"wxy");
    reader.verify(Some("a")).unwrap();
    reader.verify(None).unwrap();
}

#[test]
fn rejects_truncation_corruption_and_oversized_payload() {
    let archive = build(&[("weights", b"abcdef")]);
    let mut truncated = archive.clone();
    truncated.pop();
    assert_eq!(
        Reader::open(Cursor::new(truncated), Limits::default())
            .err()
            .unwrap()
            .kind(),
        ErrorKind::InvalidData
    );

    let mut corrupted = archive.clone();
    corrupted[12] ^= 1;
    let mut reader = Reader::open(Cursor::new(corrupted), Limits::default()).unwrap();
    assert_eq!(
        reader.verify(None).unwrap_err().kind(),
        ErrorKind::InvalidData
    );

    let limits = Limits {
        max_tensor_bytes: 4,
        ..Limits::default()
    };
    assert_eq!(
        Reader::open(Cursor::new(archive), limits)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn writer_rejects_short_stream_and_duplicate_names() {
    let mut writer = Writer::new(Vec::new(), Limits::default()).unwrap();
    assert_eq!(
        writer
            .add_tensor("x", "u8", &[4], 4, &b"abc"[..])
            .unwrap_err()
            .kind(),
        ErrorKind::UnexpectedEof
    );

    let mut writer = Writer::new(Vec::new(), Limits::default()).unwrap();
    writer.add_tensor("x", "u8", &[1], 1, &b"a"[..]).unwrap();
    assert_eq!(
        writer
            .add_tensor("x", "u8", &[1], 1, &b"b"[..])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}
