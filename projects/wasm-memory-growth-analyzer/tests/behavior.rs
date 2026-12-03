use wasm_memory_growth_analyzer::{
    analyze, parse_module, Event, Instance, Manifest, Memory, PAGE_SIZE,
};

fn fixture_manifest() -> Manifest {
    Manifest {
        instances: vec![Instance {
            name: "fixture".into(),
            memory_index: 0,
            events: vec![Event::Grow { pages: 1 }, Event::Grow { pages: 2 }],
        }],
    }
}

#[test]
fn fixture_bounds_produce_hand_calculated_peak_pages() {
    let cases = [
        (
            include_bytes!("../fixtures/bounded.wasm").as_slice(),
            Some(8),
            5,
        ),
        (
            include_bytes!("../fixtures/unbounded.wasm").as_slice(),
            None,
            5,
        ),
    ];

    for (module, maximum, expected_peak) in cases {
        let memories = parse_module(module).expect("valid fixture module");
        let report = analyze(memories, fixture_manifest(), None, 0.75, 100);
        assert_eq!(report.summaries.len(), 1);
        assert_eq!(report.summaries[0].initial_pages, 2);
        assert_eq!(report.summaries[0].maximum_pages, maximum);
        assert_eq!(report.summaries[0].peak_pages, expected_peak);
        assert_eq!(report.summaries[0].final_pages, expected_peak);
        assert!(report
            .findings
            .iter()
            .all(|finding| finding.code != "growth_failure_risk"));
    }
}

#[test]
fn growth_failure_fixture_reports_second_event_and_keeps_successful_growth() {
    let memories = parse_module(include_bytes!("../fixtures/growth-failure.wasm"))
        .expect("valid fixture module");
    let report = analyze(memories, fixture_manifest(), None, 1.0, 100);

    assert_eq!(report.summaries[0].initial_pages, 2);
    assert_eq!(report.summaries[0].maximum_pages, Some(3));
    assert_eq!(report.summaries[0].peak_pages, 3);
    assert_eq!(report.summaries[0].final_pages, 3);
    let failures = report
        .findings
        .iter()
        .filter(|finding| finding.code == "growth_failure_risk")
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].instance, "fixture");
    assert_eq!(failures[0].event, Some(1));
}

#[test]
fn byte_accounting_and_report_serialization_are_stable() {
    let memory = Memory {
        initial: 1,
        maximum: Some(4),
        memory64: false,
    };
    let manifest = Manifest {
        instances: vec![Instance {
            name: "allocator".into(),
            memory_index: 0,
            events: vec![
                Event::Allocate { bytes: PAGE_SIZE },
                Event::Grow { pages: 1 },
                Event::Allocate { bytes: 1 },
                Event::Release { bytes: PAGE_SIZE },
            ],
        }],
    };

    let first = analyze(vec![memory.clone()], manifest.clone(), None, 1.0, 100);
    let second = analyze(vec![memory], manifest, None, 1.0, 100);
    assert_eq!(first.summaries[0].peak_live_bytes, PAGE_SIZE + 1);
    assert_eq!(first.summaries[0].peak_pages, 2);
    assert_eq!(first.summaries[0].final_pages, 2);
    assert_eq!(first.summaries[0].peak_page_utilization, Some(1.0));
    assert_eq!(first.summaries[0].peak_utilization_event, Some(0));
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
}
