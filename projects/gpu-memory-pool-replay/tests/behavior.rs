use gpu_memory_pool_replay::{replay, Event, Policy, Trace};
#[test]
fn replay_is_deterministic_and_coalescing_enables_reuse() {
    let t = Trace {
        capacity: 16,
        events: vec![
            Event::Alloc {
                id: 1,
                size: 4,
                alignment: 1,
                lifetime: 3,
            },
            Event::Alloc {
                id: 2,
                size: 4,
                alignment: 1,
                lifetime: 3,
            },
            Event::Free { id: 1 },
            Event::Free { id: 2 },
            Event::Alloc {
                id: 3,
                size: 8,
                alignment: 1,
                lifetime: 3,
            },
        ],
    };
    let a = replay(&t, Policy::FirstFit, true).unwrap();
    let b = replay(&t, Policy::FirstFit, true).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.allocation_failures, 0);
    assert_eq!(a.reuse_count, 1);
    let no = replay(&t, Policy::FirstFit, false).unwrap();
    assert_eq!(no.allocation_failures, 0);
    assert_eq!(no.peak_reserved_bytes, 16);
}
#[test]
fn validates_alignment_and_capacity() {
    let t = Trace {
        capacity: 4,
        events: vec![Event::Alloc {
            id: 1,
            size: 8,
            alignment: 1,
            lifetime: 3,
        }],
    };
    assert_eq!(
        replay(&t, Policy::BestFit, true)
            .unwrap()
            .allocation_failures,
        1
    );
    let bad = Trace {
        capacity: 4,
        events: vec![Event::Alloc {
            id: 1,
            size: 1,
            alignment: 3,
            lifetime: 3,
        }],
    };
    assert!(bad.validate().is_err());
}
