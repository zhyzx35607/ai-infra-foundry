use wasm_memory_growth_analyzer::parse_module;

const HEADER: &[u8] = b"\0asm\x01\0\0\0";

fn module(sections: &[u8]) -> Vec<u8> {
    [HEADER, sections].concat()
}

#[test]
fn imported_memories_precede_defined_memories_in_the_index_space() {
    // import env.memory: limits min=2, max=8; followed by a defined memory min=1.
    let bytes = module(&[
        0x02, 0x10, 0x01, 0x03, b'e', b'n', b'v', 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02,
        0x01, 0x02, 0x08, 0x05, 0x03, 0x01, 0x00, 0x01,
    ]);

    let memories = parse_module(&bytes).expect("valid module");
    assert_eq!(memories.len(), 2);
    assert_eq!(memories[0].initial, 2);
    assert_eq!(memories[0].maximum, Some(8));
    assert_eq!(memories[1].initial, 1);
}

#[test]
fn memory64_flag_uses_the_standard_limits_bit() {
    // memory64 is flag bit 2; the max-present bit is bit 0.
    let bytes = module(&[0x05, 0x04, 0x01, 0x05, 0x02, 0x04]);

    let memories = parse_module(&bytes).expect("valid memory64 limits");
    assert_eq!(memories.len(), 1);
    assert!(memories[0].memory64);
    assert_eq!(memories[0].initial, 2);
    assert_eq!(memories[0].maximum, Some(4));
}

#[test]
fn shared_memory_without_a_maximum_is_rejected() {
    // Shared is flag bit 1 and requires an explicit maximum.
    let bytes = module(&[0x05, 0x03, 0x01, 0x02, 0x02]);

    assert!(parse_module(&bytes).is_err());
}
