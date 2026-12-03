use ebpf_event_decoder::{DecodeConfig, DiagnosticKind, Endianness, PerfDecoder, RingDecoder};

#[test]
fn big_endian_perf_loss_uses_configured_alignment() {
    let config = DecodeConfig {
        endianness: Endianness::Big,
        alignment: 16,
        ..DecodeConfig::default()
    };
    let mut record = Vec::new();
    record.extend_from_slice(&2u32.to_be_bytes());
    record.extend_from_slice(&0u16.to_be_bytes());
    record.extend_from_slice(&24u16.to_be_bytes());
    record.extend_from_slice(&7u64.to_be_bytes());
    record.extend_from_slice(&9u64.to_be_bytes());
    record.resize(32, 0);

    let mut decoder = PerfDecoder::new(config);
    let batch = decoder.feed(&record);
    assert!(batch.diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == DiagnosticKind::LostSamples && diagnostic.count == 9
    }));
}

#[test]
fn corrupt_perf_header_resynchronizes_and_partial_ring_record_reports_truncation() {
    let mut perf_stream = Vec::new();
    perf_stream.extend_from_slice(&1u32.to_le_bytes());
    perf_stream.extend_from_slice(&0u16.to_le_bytes());
    perf_stream.extend_from_slice(&4u16.to_le_bytes());
    perf_stream.extend_from_slice(&perf_record(7, b"xy"));

    let mut perf = PerfDecoder::new(DecodeConfig::default());
    let perf_batch = perf.feed(&perf_stream);
    assert_eq!(perf_batch.events.len(), 1, "batch: {perf_batch:?}");
    assert_eq!(perf_batch.events[0].offset, 8);
    assert!(perf_batch.diagnostics.iter().any(|diagnostic| {
        diagnostic.offset == 0 && diagnostic.kind == DiagnosticKind::Corrupt
    }));

    let mut ring_record = Vec::new();
    ring_record.extend_from_slice(&10u32.to_le_bytes());
    ring_record.extend_from_slice(&[0; 4]);
    ring_record.extend_from_slice(b"xy");
    let mut ring = RingDecoder::new(DecodeConfig::default());
    assert!(ring.feed(&ring_record).events.is_empty());
    let ring_batch = ring.finish();
    assert!(ring_batch.diagnostics.iter().any(|diagnostic| {
        diagnostic.offset == 0
            && diagnostic.kind == DiagnosticKind::Truncated
            && diagnostic.bytes == ring_record.len() as u64
    }));
}

fn perf_record(record_type: u32, payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u16;
    let mut record = Vec::new();
    record.extend_from_slice(&record_type.to_le_bytes());
    record.extend_from_slice(&0u16.to_le_bytes());
    record.extend_from_slice(&size.to_le_bytes());
    record.extend_from_slice(payload);
    let padded = record.len().next_multiple_of(8);
    record.resize(padded, 0);
    record
}
