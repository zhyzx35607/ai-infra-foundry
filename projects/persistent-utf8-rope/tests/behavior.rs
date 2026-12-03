use persistent_utf8_rope::{Edit, Position, Rope, Transaction, Unit};

#[test]
fn cached_metrics_and_coordinates_respect_utf8_and_utf16_boundaries() {
    let rope = Rope::new("aé🙂\nz");
    let metrics = rope.metrics();

    assert_eq!(metrics.bytes, 9);
    assert_eq!(metrics.scalars, 5);
    assert_eq!(metrics.utf16_units, 6);
    assert_eq!(metrics.newlines, 1);

    let byte_boundaries = [0, 1, 3, 7, 8, 9];
    let scalar_offsets = [0, 1, 2, 3, 4, 5];
    let utf16_offsets = [0, 1, 2, 4, 5, 6];
    for ((byte, scalar), utf16) in byte_boundaries
        .into_iter()
        .zip(scalar_offsets)
        .zip(utf16_offsets)
    {
        assert_eq!(rope.byte_to_unit(byte, Unit::Scalar).unwrap(), scalar);
        assert_eq!(rope.byte_to_unit(byte, Unit::Utf16).unwrap(), utf16);
        assert_eq!(rope.unit_to_byte(scalar, Unit::Scalar).unwrap(), byte);
        assert_eq!(rope.unit_to_byte(utf16, Unit::Utf16).unwrap(), byte);
    }

    assert!(rope.byte_to_unit(2, Unit::Utf16).is_err()); // inside é
    assert!(rope.unit_to_byte(3, Unit::Utf16).is_err()); // halfway through 🙂
    assert_eq!(
        rope.byte_to_position(7).unwrap(),
        Position {
            line: 0,
            character: 4
        }
    );
    assert_eq!(
        rope.position_to_byte(Position {
            line: 1,
            character: 0
        })
        .unwrap(),
        8
    );
    assert!(rope
        .position_to_byte(Position {
            line: 0,
            character: 3
        })
        .is_err());
}

#[test]
fn language_server_positions_handle_crlf_and_large_columns_safely() {
    let rope = Rope::new("a\r\nb");
    assert_eq!(rope.metrics().newlines, 1);
    assert_eq!(
        rope.position_to_byte(Position {
            line: 0,
            character: 1
        })
        .unwrap(),
        1
    );
    assert_eq!(
        rope.position_to_byte(Position {
            line: 1,
            character: 0
        })
        .unwrap(),
        3
    );
    assert!(rope.byte_to_position(2).is_err());
    assert!(rope
        .position_to_byte(Position {
            line: 0,
            character: 2
        })
        .is_err());
    assert!(rope
        .position_to_byte(Position {
            line: 1,
            character: usize::MAX
        })
        .is_err());
}

#[test]
fn split_join_and_edits_preserve_old_snapshots() {
    let original = Rope::new("Aé🙂B\nlast");
    let snapshot = original.snapshot();

    let (left, right) = original.split_at_byte(3).unwrap();
    assert_eq!(left.concat(&right).to_string(), original.to_string());

    let inserted = original.insert(3, "界").unwrap();
    let deleted = inserted.delete(3..6).unwrap();
    assert_eq!(deleted.to_string(), "Aé🙂B\nlast");
    assert_eq!(snapshot.rope().to_string(), "Aé🙂B\nlast");
    assert_eq!(original.to_string(), "Aé🙂B\nlast");
}

#[test]
fn multi_edit_coordinates_are_original_and_overlaps_fail_atomically() {
    let original = Rope::new("one🙂two\nthree");
    let snapshot = original.snapshot();
    let edits = [
        Edit {
            range: 7..10,
            replacement: "TWO".to_owned(),
        },
        Edit {
            range: 0..3,
            replacement: "ONE".to_owned(),
        },
    ];

    let changed = Transaction::apply(&snapshot, &edits).unwrap();
    assert_eq!(changed.rope().to_string(), "ONE🙂TWO\nthree");
    assert_eq!(snapshot.rope().to_string(), "one🙂two\nthree");

    let overlapping = [
        Edit {
            range: 0..8,
            replacement: String::new(),
        },
        Edit {
            range: 7..10,
            replacement: String::new(),
        },
    ];
    assert!(Transaction::apply(&snapshot, &overlapping).is_err());
    assert_eq!(snapshot.rope().to_string(), "one🙂two\nthree");
}

#[test]
fn large_build_has_logarithmic_height_and_exact_cached_counts() {
    let text = "aé🙂\n".repeat(20_000);
    let rope = Rope::new(&text);
    let metrics = rope.metrics();

    assert_eq!(rope.to_string(), text);
    assert_eq!(metrics.bytes, 8 * 20_000);
    assert_eq!(metrics.scalars, 4 * 20_000);
    assert_eq!(metrics.utf16_units, 5 * 20_000);
    assert_eq!(metrics.newlines, 20_000);
    assert!(
        metrics.height <= 32,
        "unexpected tree height: {}",
        metrics.height
    );
}
