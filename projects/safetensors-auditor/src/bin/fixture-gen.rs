use std::{env, fs, path::PathBuf};

fn fixture(header: &str, payload: &[u8]) -> Vec<u8> {
    let padding = (8 - header.len() % 8) % 8;
    let header_bytes = header.len() + padding;
    let mut out = (header_bytes as u64).to_le_bytes().to_vec();
    out.extend_from_slice(header.as_bytes());
    out.extend(std::iter::repeat_n(b' ', padding));
    out.extend_from_slice(payload);
    out
}

fn main() {
    let dir = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("fixtures/generated"));
    fs::create_dir_all(&dir).expect("create fixture directory");
    let cases = [
        (
            "valid",
            r#"{"weight":{"dtype":"F32","shape":[2],"data_offsets":[0,8]},"__metadata__":{"format":"fixture"}}"#,
            vec![0; 8],
        ),
        ("malformed_json", "{", vec![]),
        (
            "range_out_of_file",
            r#"{"weight":{"dtype":"F32","shape":[2],"data_offsets":[0,12]}}"#,
            vec![0; 8],
        ),
        (
            "overlap",
            r#"{"a":{"dtype":"U8","shape":[4],"data_offsets":[0,4]},"b":{"dtype":"U8","shape":[2],"data_offsets":[2,4]}}"#,
            vec![0; 4],
        ),
        (
            "invalid_offsets",
            r#"{"weight":{"dtype":"U8","shape":[2],"data_offsets":[1,3]}}"#,
            vec![0; 3],
        ),
        (
            "unsupported_dtype",
            r#"{"weight":{"dtype":"UNKNOWN","shape":[1],"data_offsets":[0,1]}}"#,
            vec![0; 1],
        ),
        (
            "shape_mismatch",
            r#"{"weight":{"dtype":"F32","shape":[2],"data_offsets":[0,4]}}"#,
            vec![0; 4],
        ),
        (
            "truncated",
            r#"{"weight":{"dtype":"U8","shape":[4],"data_offsets":[0,4]}}"#,
            vec![0; 2],
        ),
        (
            "size_overflow",
            r#"{"weight":{"dtype":"U64","shape":[18446744073709551615,2],"data_offsets":[0,0]}}"#,
            vec![],
        ),
        (
            "malformed_metadata",
            r#"{"__metadata__":[],"weight":{"dtype":"U8","shape":[1],"data_offsets":[0,1]}}"#,
            vec![0],
        ),
        (
            "duplicate_name",
            r#"{"weight":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"weight":{"dtype":"U8","shape":[1],"data_offsets":[0,1]}}"#,
            vec![0],
        ),
    ];
    for (name, header, payload) in cases {
        fs::write(
            dir.join(format!("{name}.safetensors")),
            fixture(header, &payload),
        )
        .expect("write fixture");
    }
    fs::write(dir.join("truncated_length.safetensors"), [1, 2, 3])
        .expect("write truncated header length");
    fs::write(
        dir.join("header_limit.safetensors"),
        200_000_000u64.to_le_bytes(),
    )
    .expect("write oversized header length");
}
