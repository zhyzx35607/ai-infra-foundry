use resp3_protocol_engine::{DecodeError, Decoder, Limits, SessionAuditor, Value};

#[test]
fn every_byte_boundary_decodes_same_nested_value() {
    let frame = b"|1\r\n+meta\r\n:1\r\n*2\r\n$3\r\none\r\n%1\r\n+key\r\n#t\r\n";
    let mut whole = Decoder::new(Limits::default());
    let expected = whole.feed(frame).unwrap();
    assert_eq!(expected.len(), 1);
    for split in 0..=frame.len() {
        let mut decoder = Decoder::new(Limits::default());
        let mut values = decoder.feed(&frame[..split]).unwrap();
        values.extend(decoder.feed(&frame[split..]).unwrap());
        decoder.finish().unwrap();
        assert_eq!(values, expected);
    }
}

#[test]
fn streamed_forms_limits_and_invalid_frames() {
    let mut decoder = Decoder::new(Limits::default());
    assert_eq!(
        decoder.feed(b"$?\r\n;3\r\nabc\r\n;0\r\n").unwrap(),
        vec![Value::StreamedString(b"abc".to_vec())]
    );
    assert!(matches!(
        Decoder::new(Limits {
            max_depth: 1,
            ..Limits::default()
        })
        .feed(b"*1\r\n*1\r\n:1\r\n"),
        Err(DecodeError::Limit(_))
    ));
    assert!(matches!(
        Decoder::new(Limits {
            max_frame_bytes: 8,
            ..Limits::default()
        })
        .feed(b"$999999999\r\n"),
        Err(DecodeError::Limit(_))
    ));
    assert!(matches!(
        Decoder::new(Limits::default()).feed(b"?bad\r\n"),
        Err(DecodeError::Invalid(_))
    ));
}

#[test]
fn auditor_tracks_push_and_unmatched_exchanges() {
    let mut auditor = SessionAuditor::default();
    auditor.observe_request(Value::Array(vec![]));
    auditor.observe_reply(Value::Push(vec![]));
    auditor.observe_reply(Value::SimpleString("ok".into()));
    auditor.observe_reply(Value::Null);
    auditor.observe_request(Value::Null);
    auditor.finish();
    assert_eq!(auditor.pushes.len(), 1);
    assert_eq!(
        auditor
            .diagnostics
            .iter()
            .map(|d| d.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["unmatched_reply", "unmatched_request"]
    );
}

#[test]
fn adversarial_lengths_reject_before_payload_allocation() {
    let mut decoder = Decoder::new(Limits {
        max_frame_bytes: 32,
        max_aggregate_items: 4,
        ..Limits::default()
    });
    assert!(matches!(
        decoder.feed(b"$9223372036854775807\r\n"),
        Err(DecodeError::Limit(_))
    ));
    let mut decoder = Decoder::new(Limits {
        max_frame_bytes: 32,
        max_aggregate_items: 4,
        ..Limits::default()
    });
    assert!(matches!(
        decoder.feed(b"*5\r\n"),
        Err(DecodeError::Limit(_))
    ));
}
