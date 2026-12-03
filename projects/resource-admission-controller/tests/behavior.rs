use resource_admission_controller::{
    replay, Config, Decision, Engine, Policy, PreemptionVictimPolicy, QueueOrder, Record,
    ResourceVector, Workload,
};
use std::collections::BTreeMap;

fn config(policy: Policy, accelerator_mb: u64, cpu_millis: u64, host_memory_mb: u64) -> Config {
    Config {
        capacity: ResourceVector {
            accelerator_mb,
            cpu_millis,
            host_memory_mb,
        },
        tenant_limits: BTreeMap::from([("limited".to_owned(), 1)]),
        policy,
        queue_order: QueueOrder::PriorityFifo,
        preemption_victim_policy: PreemptionVictimPolicy::LowestPriorityFirst,
    }
}

fn workload(id: &str, tenant: &str, resources: ResourceVector, priority: i32) -> Workload {
    Workload {
        id: id.to_owned(),
        tenant: tenant.to_owned(),
        resources,
        priority,
        deadline_ms: None,
        duration_ms: 100,
    }
}

fn request(id: &str, tenant: &str, accelerator_mb: u64, priority: i32) -> Workload {
    workload(
        id,
        tenant,
        ResourceVector {
            accelerator_mb,
            cpu_millis: 0,
            host_memory_mb: 0,
        },
        priority,
    )
}

#[test]
fn multi_resource_reservation_is_atomic_and_release_drains_queue() {
    let first_resources = ResourceVector {
        accelerator_mb: 60,
        cpu_millis: 1_500,
        host_memory_mb: 3_000,
    };
    let second_resources = ResourceVector {
        accelerator_mb: 50,
        cpu_millis: 700,
        host_memory_mb: 1_500,
    };
    let report = replay(
        config(Policy::Queue { max_wait_ms: 20 }, 100, 2_000, 4_000),
        [
            Record::Admit {
                at_ms: 0,
                workload: workload("first", "one", first_resources, 1),
            },
            Record::Admit {
                at_ms: 1,
                workload: workload("second", "two", second_resources, 1),
            },
            Record::Release {
                at_ms: 5,
                id: "first".to_owned(),
            },
        ],
    )
    .expect("trace is valid");

    assert_eq!(
        report.events[1].result,
        Decision::Queued {
            id: "second".to_owned(),
            reason: "resource_capacity".to_owned(),
        }
    );
    assert_eq!(report.utilization, second_resources);
    assert!(report.events.iter().any(|event| {
        event.at_ms == 5
            && event.result
                == Decision::Admitted {
                    id: "second".into(),
                }
    }));
    assert_eq!(report.tenant_metrics["two"].wait_ms, 4);
}

#[test]
fn tenant_concurrency_limit_queues_even_when_capacity_is_available() {
    let report = replay(
        config(Policy::Queue { max_wait_ms: 10 }, 100, 100, 100),
        [
            Record::Admit {
                at_ms: 0,
                workload: request("one", "limited", 10, 1),
            },
            Record::Admit {
                at_ms: 1,
                workload: request("two", "limited", 10, 1),
            },
            Record::Release {
                at_ms: 3,
                id: "one".to_owned(),
            },
        ],
    )
    .expect("trace is valid");

    assert!(matches!(report.events[1].result, Decision::Queued { .. }));
    assert_eq!(report.utilization.accelerator_mb, 10);
    let metrics = &report.tenant_metrics["limited"];
    assert_eq!(metrics.admitted, 2);
    assert_eq!(metrics.rejected, 0);
    assert_eq!(metrics.wait_ms, 2);
    assert_eq!(metrics.mean_wait_ms, 1.0);
    assert_eq!(report.average_wait_ms, 1.0);
}

#[test]
fn queued_work_is_priority_ordered_then_fifo() {
    let report = replay(
        config(Policy::Queue { max_wait_ms: 20 }, 100, 100, 100),
        [
            Record::Admit {
                at_ms: 0,
                workload: request("blocker", "blocker", 100, 0),
            },
            Record::Admit {
                at_ms: 1,
                workload: request("low", "low", 30, 1),
            },
            Record::Admit {
                at_ms: 2,
                workload: request("high-first", "high-a", 40, 9),
            },
            Record::Admit {
                at_ms: 3,
                workload: request("high-second", "high-b", 40, 9),
            },
            Record::Release {
                at_ms: 4,
                id: "blocker".to_owned(),
            },
        ],
    )
    .expect("trace is valid");

    let admitted_after_release: Vec<&str> = report
        .events
        .iter()
        .filter_map(|event| match &event.result {
            Decision::Admitted { id } if event.at_ms == 4 => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(admitted_after_release, ["high-first", "high-second"]);
    assert_eq!(report.utilization.accelerator_mb, 80);
}

#[test]
fn failed_preemption_rolls_back_every_victim_and_deadline_rejection_is_counted() {
    let report = replay(
        config(Policy::Preempt { max_wait_ms: 0 }, 100, 100, 100),
        [
            Record::Admit {
                at_ms: 0,
                workload: workload(
                    "victim-a",
                    "a",
                    ResourceVector {
                        accelerator_mb: 50,
                        cpu_millis: 20,
                        host_memory_mb: 0,
                    },
                    1,
                ),
            },
            Record::Admit {
                at_ms: 0,
                workload: workload(
                    "victim-b",
                    "b",
                    ResourceVector {
                        accelerator_mb: 20,
                        cpu_millis: 50,
                        host_memory_mb: 0,
                    },
                    2,
                ),
            },
            Record::Admit {
                at_ms: 0,
                workload: workload(
                    "protected",
                    "protected",
                    ResourceVector {
                        accelerator_mb: 0,
                        cpu_millis: 30,
                        host_memory_mb: 0,
                    },
                    10,
                ),
            },
            Record::Admit {
                at_ms: 1,
                workload: workload(
                    "cannot-fit-atomically",
                    "requester",
                    ResourceVector {
                        accelerator_mb: 80,
                        cpu_millis: 80,
                        host_memory_mb: 0,
                    },
                    9,
                ),
            },
            Record::Admit {
                at_ms: 2,
                workload: Workload {
                    deadline_ms: Some(1),
                    ..request("expired", "deadline-tenant", 1, 1)
                },
            },
        ],
    )
    .expect("trace is valid");

    assert_eq!(
        report.utilization,
        ResourceVector {
            accelerator_mb: 70,
            cpu_millis: 100,
            host_memory_mb: 0,
        }
    );
    assert!(!report
        .events
        .iter()
        .any(|event| matches!(event.result, Decision::Preempted { .. })));
    assert!(report.events.iter().any(|event| {
        event.result
            == Decision::Rejected {
                id: "cannot-fit-atomically".to_owned(),
                reason: "resource_capacity".to_owned(),
            }
    }));
    assert!(report.events.iter().any(|event| {
        event.result
            == Decision::Rejected {
                id: "expired".to_owned(),
                reason: "deadline_expired".to_owned(),
            }
    }));
    assert_eq!(report.tenant_metrics["deadline-tenant"].rejected, 1);
}

#[test]
fn queued_request_expiry_records_rejection_without_changing_reservations() {
    let report = replay(
        config(Policy::Queue { max_wait_ms: 2 }, 10, 10, 10),
        [
            Record::Admit {
                at_ms: 0,
                workload: request("holder", "holder", 10, 0),
            },
            Record::Admit {
                at_ms: 1,
                workload: request("waiting", "waiting", 1, 1),
            },
            Record::Advance { at_ms: 4 },
        ],
    )
    .expect("trace is valid");

    assert!(report.events.iter().any(|event| event.result
        == Decision::Expired {
            id: "waiting".into()
        }));
    assert_eq!(report.tenant_metrics["waiting"].rejected, 1);
    assert_eq!(report.utilization.accelerator_mb, 10);
}

#[test]
fn invalid_admission_does_not_advance_time_or_expire_reservations() {
    let mut engine = Engine::new(config(Policy::Queue { max_wait_ms: 10 }, 10, 10, 10))
        .expect("config is valid");
    engine
        .apply(Record::Admit {
            at_ms: 0,
            workload: request("holder", "holder", 10, 1),
        })
        .expect("holder is admitted");

    let invalid = engine.apply(Record::Admit {
        at_ms: 20,
        workload: request("oversized", "tenant", 11, 1),
    });
    assert!(invalid.is_err());
    engine
        .apply(Record::Release {
            at_ms: 5,
            id: "holder".into(),
        })
        .expect("failed input did not advance simulated time");

    let report = engine.report();
    assert_eq!(report.utilization, ResourceVector::default());
    assert!(report.events.iter().any(|event| {
        event.at_ms == 5
            && event.result
                == Decision::Released {
                    id: "holder".into(),
                }
    }));
    assert!(!report.events.iter().any(|event| {
        event.result
            == Decision::DurationExpired {
                id: "holder".into(),
            }
    }));
}

#[test]
fn workload_ids_remain_unique_after_reservations_end() {
    let mut engine = Engine::new(config(Policy::Queue { max_wait_ms: 10 }, 10, 10, 10))
        .expect("config is valid");
    engine
        .apply(Record::Admit {
            at_ms: 0,
            workload: request("reused", "tenant", 1, 1),
        })
        .expect("first admission is valid");
    engine
        .apply(Record::Advance { at_ms: 100 })
        .expect("reservation expires");

    let duplicate = engine.apply(Record::Admit {
        at_ms: 101,
        workload: request("reused", "tenant", 1, 1),
    });
    assert!(duplicate.is_err());
    engine
        .apply(Record::Admit {
            at_ms: 100,
            workload: request("new-id", "tenant", 1, 1),
        })
        .expect("duplicate input did not advance simulated time");
}

#[test]
fn pending_work_expires_at_its_deadline() {
    let report = replay(
        config(Policy::Queue { max_wait_ms: 100 }, 10, 10, 10),
        [
            Record::Admit {
                at_ms: 0,
                workload: request("holder", "holder", 10, 0),
            },
            Record::Admit {
                at_ms: 1,
                workload: Workload {
                    deadline_ms: Some(2),
                    ..request("waiting", "waiting", 1, 1)
                },
            },
            Record::Advance { at_ms: 3 },
        ],
    )
    .expect("trace is valid");

    assert!(report.events.iter().any(|event| {
        event.at_ms == 3
            && event.result
                == Decision::DeadlineExpired {
                    id: "waiting".into(),
                }
    }));
    assert!(!report.events.iter().any(|event| {
        event.result
            == Decision::Admitted {
                id: "waiting".into(),
            }
    }));
    assert_eq!(report.tenant_metrics["waiting"].rejected, 1);
}

#[test]
fn same_time_reservation_expiry_events_are_deterministic() {
    let report = replay(
        config(Policy::Queue { max_wait_ms: 10 }, 10, 10, 10),
        [
            Record::Admit {
                at_ms: 0,
                workload: request("zeta", "z", 1, 1),
            },
            Record::Admit {
                at_ms: 0,
                workload: request("alpha", "a", 1, 1),
            },
            Record::Advance { at_ms: 100 },
        ],
    )
    .expect("trace is valid");

    let expired: Vec<&str> = report.events[2..]
        .iter()
        .filter_map(|event| match &event.result {
            Decision::DurationExpired { id } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(expired, ["alpha", "zeta"]);
}

#[test]
fn report_exposes_normalized_utilization_and_tenant_admission_fairness() {
    let report = replay(
        config(Policy::Queue { max_wait_ms: 20 }, 100, 40, 50),
        [
            Record::Admit {
                at_ms: 0,
                workload: workload(
                    "served",
                    "tenant-a",
                    ResourceVector {
                        accelerator_mb: 60,
                        cpu_millis: 20,
                        host_memory_mb: 25,
                    },
                    1,
                ),
            },
            Record::Admit {
                at_ms: 1,
                workload: request("waiting", "tenant-b", 50, 1),
            },
        ],
    )
    .expect("trace is valid");

    assert_eq!(report.utilization_fraction.accelerator, 0.6);
    assert_eq!(report.utilization_fraction.cpu, 0.5);
    assert_eq!(report.utilization_fraction.host_memory, 0.5);
    assert_eq!(report.tenant_metrics["tenant-a"].admission_share, 1.0);
    assert_eq!(report.tenant_metrics["tenant-b"].admission_share, 0.0);
    assert_eq!(report.jain_fairness, 0.5);
}

#[test]
fn fifo_queue_order_can_be_selected_independently_of_priority() {
    let mut config = config(Policy::Queue { max_wait_ms: 20 }, 100, 100, 100);
    config.queue_order = QueueOrder::Fifo;
    let report = replay(
        config,
        [
            Record::Admit {
                at_ms: 0,
                workload: request("blocker", "blocker", 100, 0),
            },
            Record::Admit {
                at_ms: 1,
                workload: request("first", "first", 60, 1),
            },
            Record::Admit {
                at_ms: 2,
                workload: request("higher-priority", "higher", 60, 9),
            },
            Record::Release {
                at_ms: 3,
                id: "blocker".to_owned(),
            },
        ],
    )
    .expect("trace is valid");

    let admitted_at_release: Vec<&str> = report
        .events
        .iter()
        .filter_map(|event| match &event.result {
            Decision::Admitted { id } if event.at_ms == 3 => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(admitted_at_release, ["first"]);
}

#[test]
fn oldest_first_preemption_records_the_displacement_cause_and_requester() {
    let mut config = config(Policy::Preempt { max_wait_ms: 0 }, 100, 100, 100);
    config.preemption_victim_policy = PreemptionVictimPolicy::OldestFirst;
    let report = replay(
        config,
        [
            Record::Admit {
                at_ms: 0,
                workload: request("older", "a", 30, 5),
            },
            Record::Admit {
                at_ms: 1,
                workload: request("lower-priority", "b", 30, 1),
            },
            Record::Admit {
                at_ms: 2,
                workload: request("requester", "c", 70, 10),
            },
        ],
    )
    .expect("trace is valid");

    assert!(report.events.iter().any(|event| {
        event.at_ms == 2
            && event.result
                == Decision::Preempted {
                    id: "older".into(),
                    by: "requester".into(),
                    reason: "higher_priority_workload".into(),
                }
    }));
    assert!(!report.events.iter().any(|event| {
        matches!(&event.result, Decision::Preempted { id, .. } if id == "lower-priority")
    }));
}

#[test]
fn rejection_reason_distinguishes_tenant_and_resource_failures() {
    let report = replay(
        config(Policy::Queue { max_wait_ms: 0 }, 100, 100, 100),
        [
            Record::Admit {
                at_ms: 0,
                workload: request("limited-holder", "limited", 10, 1),
            },
            Record::Admit {
                at_ms: 1,
                workload: request("over-tenant-limit", "limited", 10, 1),
            },
            Record::Admit {
                at_ms: 2,
                workload: request("over-both-limits", "limited", 95, 1),
            },
            Record::Admit {
                at_ms: 3,
                workload: request("over-capacity", "other", 100, 1),
            },
        ],
    )
    .expect("trace is valid");

    assert!(report.events.iter().any(|event| {
        event.result
            == Decision::Rejected {
                id: "over-both-limits".into(),
                reason: "resource_capacity_and_tenant_concurrency_limit".into(),
            }
    }));
    assert!(report.events.iter().any(|event| {
        event.result
            == Decision::Rejected {
                id: "over-tenant-limit".into(),
                reason: "tenant_concurrency_limit".into(),
            }
    }));
    assert!(report.events.iter().any(|event| {
        event.result
            == Decision::Rejected {
                id: "over-capacity".into(),
                reason: "resource_capacity".into(),
            }
    }));
}
