use rpc_load_shedding_sim::{
    compare, seeded_scenario, simulate, Policy, Request, Scenario, WorkloadConfig,
};

#[test]
fn seeded_summaries_and_traces_are_byte_stable() {
    let scenario = seeded_scenario(WorkloadConfig {
        seed: 9981,
        count: 120,
        workers: 2,
        queue_capacity: 5,
        arrival_rate: 2,
        service_min: 2,
        service_max: 11,
        deadline_after: 9,
    })
    .unwrap();
    let first = compare(&scenario).unwrap();
    let second = compare(&scenario).unwrap();
    let encode = |results: &_| serde_json::to_vec(results).unwrap();
    assert_eq!(encode(&first), encode(&second));
    assert!(first.iter().all(|r| !r.events.is_empty()));
}

#[test]
fn deadline_admission_sheds_predicted_late_work_and_queue_is_bounded() {
    let scenario = Scenario {
        seed: 1,
        workers: 1,
        queue_capacity: 2,
        requests: vec![
            Request {
                id: 0,
                arrival: 0,
                service: 10,
                deadline: 30,
            },
            Request {
                id: 1,
                arrival: 0,
                service: 3,
                deadline: 30,
            },
            Request {
                id: 2,
                arrival: 0,
                service: 3,
                deadline: 12,
            },
            Request {
                id: 3,
                arrival: 0,
                service: 3,
                deadline: 30,
            },
            Request {
                id: 4,
                arrival: 0,
                service: 3,
                deadline: 30,
            },
        ],
    };
    let fifo = simulate(&scenario, Policy::Fifo).unwrap();
    let aware = simulate(&scenario, Policy::DeadlineAware).unwrap();
    let edf = simulate(&scenario, Policy::EarliestDeadlineFirst).unwrap();
    assert_eq!(fifo.summary.queue_full_rejections, 2);
    assert!(aware.summary.deadline_rejections > 0);
    assert_eq!(
        edf.outcomes.iter().find(|o| o.id == 2).unwrap().started_at,
        Some(10)
    );
    assert_eq!(
        fifo.outcomes.iter().find(|o| o.id == 2).unwrap().started_at,
        None
    );
    assert!(edf.summary.shed_work > 0);
}
