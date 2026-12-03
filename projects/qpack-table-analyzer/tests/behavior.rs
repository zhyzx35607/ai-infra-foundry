use qpack_table_analyzer::{analyze, decode_integer, Input, Section};

fn input(encoder: Vec<u8>) -> Input {
    Input {
        max_capacity: 128,
        max_instructions: 100,
        max_stream_bytes: 1024,
        encoder,
        decoder: Vec::new(),
        sections: Vec::new(),
    }
}

#[test]
fn prefixed_integer_handles_boundaries_and_rejects_truncation_and_overflow() {
    assert_eq!(decode_integer(&[0x7e], 0, 7).unwrap(), (126, 1));
    assert_eq!(decode_integer(&[0x7f, 0], 0, 7).unwrap(), (127, 2));
    assert_eq!(decode_integer(&[0x7f, 1], 0, 7).unwrap(), (128, 2));
    assert_eq!(decode_integer(&[0xaa, 0x1f, 1], 1, 5).unwrap(), (32, 2));

    let mut maximum = vec![31];
    let mut remaining = u64::MAX - 31;
    while remaining >= 128 {
        maximum.push(((remaining as u8) & 0x7f) | 0x80);
        remaining >>= 7;
    }
    maximum.push(remaining as u8);
    assert_eq!(
        decode_integer(&maximum, 0, 5).unwrap(),
        (u64::MAX, maximum.len())
    );

    assert!(decode_integer(&[31, 0x80], 0, 5).is_err());
    let mut overflow = vec![31];
    overflow.extend(std::iter::repeat_n(0xff, 9));
    overflow.push(2);
    assert!(decode_integer(&overflow, 0, 5).is_err());
}

#[test]
fn insertions_evict_oldest_entries_and_sections_report_dependencies() {
    // Fill 66 bytes, then shrink to 64; the oldest 33-byte entry must be evicted.
    let mut scenario = input(vec![0x3f, 97, 0x41, b'a', 0, 0x41, b'b', 0, 0x3f, 33]);
    scenario.max_capacity = 128;
    scenario.sections = vec![
        Section {
            stream_id: 7,
            required_insert_count: 2,
            references: vec![1, 2],
            encoder_offset: None,
        },
        Section {
            stream_id: 9,
            required_insert_count: 3,
            references: Vec::new(),
            encoder_offset: None,
        },
    ];

    let report = analyze(&scenario);
    assert_eq!(report.insert_count, 2);
    assert_eq!(report.capacity, 64);
    assert_eq!(report.occupancy, 33);
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].absolute_index, 2);
    assert_eq!(report.blocked_streams, vec![9]);
    assert!(report.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "invalid_reference" && diagnostic.stream_id == Some(7)
    }));
    assert!(report.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "blocked_stream"
            && diagnostic.stream_id == Some(9)
            && diagnostic.offset == scenario.encoder.len()
    }));
}

#[test]
fn dynamic_and_static_name_references_use_the_referenced_name_size() {
    let report = analyze(&input(vec![
        63, 97, // capacity 128
        0x41, b'a', 0, // insert literal name "a", empty value
        0x80, 1, b'x', // insert with dynamic name reference to index 1
        0xc0, 0, // insert with static name reference :authority, empty value
    ]));
    assert_eq!(report.insert_count, 3);
    assert_eq!(report.entries[0].name_length, 10);
    assert_eq!(report.entries[0].size, 42);
    assert_eq!(report.entries[1].name_length, 1);
    assert_eq!(report.entries[1].value_length, 1);
    assert_eq!(report.occupancy, 109);
}

#[test]
fn blocked_section_unblocks_on_insert_and_ack_updates_known_count() {
    let mut scenario = input(vec![63, 97, 65, 97, 1, 120, 65, 98, 1, 121]);
    scenario.decoder = vec![0x87]; // Section Acknowledgment for stream 7.
    scenario.sections = vec![Section {
        stream_id: 7,
        required_insert_count: 2,
        references: vec![1, 2],
        encoder_offset: Some(6),
    }];

    let report = analyze(&scenario);
    assert!(report.blocked_streams.is_empty());
    assert_eq!(report.known_received_count, 2);
    assert!(report.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "blocked_stream"
            && diagnostic.offset == 6
            && diagnostic.stream_id == Some(7)
    }));
    assert!(report.transitions.iter().any(|transition| {
        transition.operation == "unblock_stream"
            && transition.offset == 6
            && transition.stream_id == Some(7)
    }));
}

#[test]
fn huffman_literal_uses_decoded_name_length_for_entry_size() {
    let mut encoder = vec![63, 97, 0x6c]; // capacity 128; Huffman name length is 12 encoded bytes.
    encoder.extend_from_slice(&[
        0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff, 0,
    ]);
    let report = analyze(&input(encoder));
    assert_eq!(report.insert_count, 1);
    assert_eq!(report.entries[0].name_length, 15);
    assert_eq!(report.entries[0].size, 47);
}

#[test]
fn truncated_instruction_and_resource_limit_have_offset_diagnostics() {
    let truncated = analyze(&input(vec![0x3f]));
    assert!(truncated.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "malformed_instruction" && diagnostic.offset == 0
    }));

    let mut bounded = input(vec![0x3f, 33, 0x41, b'a', 0]);
    bounded.max_instructions = 1;
    let limited = analyze(&bounded);
    assert!(limited
        .diagnostics
        .iter()
        .any(|diagnostic| { diagnostic.code == "instruction_limit" && diagnostic.offset == 2 }));

    bounded.max_stream_bytes = 2;
    let byte_limited = analyze(&bounded);
    assert!(byte_limited
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "stream_byte_limit"));
}
