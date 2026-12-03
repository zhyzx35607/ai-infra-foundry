use wasm_memory_growth_analyzer::{parse_module, MAX_MEMORIES};

const HEADER: &[u8] = b"\0asm\x01\0\0\0";

#[test]
fn rejects_noncanonical_lengths_duplicate_sections_and_unknown_ids() {
    let noncanonical_length = [HEADER, &[0x05, 0x81, 0x00, 0x00]].concat();
    let duplicate_memory_sections = [HEADER, &[0x05, 0x01, 0x00, 0x05, 0x01, 0x00]].concat();
    let unknown_section = [HEADER, &[0x0d, 0x00]].concat();

    assert!(parse_module(&noncanonical_length).is_err());
    assert!(parse_module(&duplicate_memory_sections).is_err());
    assert!(parse_module(&unknown_section).is_err());
}

#[test]
fn rejects_declared_memory_count_above_resource_cap() {
    let mut module = HEADER.to_vec();
    module.extend_from_slice(&[0x05, 0x03, 0xa1, 0x8d, 0x06]);
    assert!(MAX_MEMORIES < 100_001);
    assert!(parse_module(&module).is_err());
}
