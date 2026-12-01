use http2_frame_auditor::{
    decoder::{Config, Decoder, Event},
    generator::{generate, Scenario},
    validation::Validator,
};

fn decode(bytes: &[u8], max_frame: usize, max_input: u64) -> Vec<Event> {
    let mut d = Decoder::new(Config {
        max_frame_size: max_frame,
        max_input_bytes: max_input,
        max_diagnostics: 8,
    });
    let mut events = d.feed(bytes);
    events.extend(d.finish());
    events
}

#[test]
fn incremental_decode_preserves_absolute_offsets_and_reports_truncation() {
    let bytes = generate(Scenario::Valid);
    let mut d = Decoder::new(Config::default());
    let mut events = Vec::new();
    for chunk in bytes.chunks(2) {
        events.extend(d.feed(chunk));
    }
    events.extend(d.finish());
    let offsets: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Frame(f) => Some(f.offset),
            _ => None,
        })
        .collect();
    assert_eq!(offsets, vec![0, 9, 18, 28]);
    assert!(decode(&generate(Scenario::Truncated), 16_384, 1024)
        .iter()
        .any(
            |e| matches!(e, Event::Diagnostic(d) if d.code == "truncated_payload" && d.offset == 0)
        ));
}

#[test]
fn declared_frame_and_input_limits_stop_at_stable_offsets() {
    let oversized = decode(&generate(Scenario::Oversized), 16_384, 32_768);
    assert!(
        matches!(&oversized[0], Event::Diagnostic(d) if d.code == "frame_size_exceeded" && d.offset == 0)
    );
    let limited = decode(&generate(Scenario::Valid), 16_384, 10);
    assert!(limited.iter().any(
        |e| matches!(e, Event::Diagnostic(d) if d.code == "input_limit_exceeded" && d.offset == 10)
    ));
}

#[test]
fn validator_catches_interleaving_and_control_constraints() {
    let mut d = Decoder::new(Config::default());
    let events = d.feed(&generate(Scenario::Sequence));
    let mut validator = Validator::default();
    let codes: Vec<_> = events
        .into_iter()
        .filter_map(|e| match e {
            Event::Frame(f) => Some(
                validator
                    .validate(&f)
                    .into_iter()
                    .map(|d| d.code)
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(codes.contains(&"CONTINUATION_SEQUENCE"));
    let events = decode(&generate(Scenario::ControlLength), 16_384, 1024);
    let mut validator = Validator::default();
    let codes: Vec<_> = events
        .into_iter()
        .filter_map(|e| match e {
            Event::Frame(f) => Some(
                validator
                    .validate(&f)
                    .into_iter()
                    .map(|d| d.code)
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(codes.contains(&"SETTINGS_REQUIRED"));
    assert!(codes.contains(&"PING_LENGTH"));
}
