use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

use http_admission_control::{AdmissionController, AdmissionError, Config};
use tokio::task::JoinSet;

const REQUESTS: usize = 180;
const BACKEND_CAPACITY: usize = 5;
const BACKEND_TIMEOUT: Duration = Duration::from_millis(65);
const LATENCY_STEP: Duration = Duration::from_millis(20);

#[derive(Clone, Copy)]
enum Policy {
    Fixed,
    Adaptive,
}

struct ScenarioResult {
    timeouts: usize,
    rejected: usize,
    max_in_flight: usize,
    final_limit: usize,
}

fn config(policy: Policy, queue_timeout: Duration) -> Config {
    let (initial_limit, min_limit, max_limit) = match policy {
        Policy::Fixed => (16, 16, 16),
        Policy::Adaptive => (16, 2, 16),
    };

    Config {
        initial_limit,
        min_limit,
        max_limit,
        queue_capacity: REQUESTS,
        queue_timeout,
        sample_window: 16,
        update_interval: Duration::from_millis(5),
        latency_target: Duration::from_millis(35),
    }
}

async fn run_scenario(policy: Policy) -> ScenarioResult {
    let controller = AdmissionController::new(config(policy, Duration::from_secs(3)));
    let backend_in_flight = Arc::new(AtomicUsize::new(0));
    let mut tasks = JoinSet::new();
    let scenario_started = tokio::time::Instant::now();

    for _ in 0..REQUESTS {
        let controller = controller.clone();
        let backend_in_flight = Arc::clone(&backend_in_flight);
        tasks.spawn(async move {
            let permit = match controller.acquire().await {
                Ok(permit) => permit,
                Err(AdmissionError::QueueFull | AdmissionError::DeadlineExceeded) => {
                    return (false, true)
                }
            };

            let active = backend_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            let latency = if scenario_started.elapsed() >= LATENCY_STEP {
                if active > BACKEND_CAPACITY {
                    Duration::from_millis(90)
                } else {
                    Duration::from_millis(40)
                }
            } else {
                Duration::from_millis(15)
            };
            let timed_out = latency > BACKEND_TIMEOUT;
            tokio::time::sleep(latency).await;
            backend_in_flight.fetch_sub(1, Ordering::SeqCst);
            controller.record_latency(latency, timed_out);
            drop(permit);
            (timed_out, false)
        });
        tokio::time::sleep(Duration::from_micros(250)).await;
    }

    let mut timeouts = 0;
    let mut rejected = 0;
    while let Some(result) = tasks.join_next().await {
        let (timed_out, was_rejected) = result.expect("scenario task should complete");
        timeouts += usize::from(timed_out);
        rejected += usize::from(was_rejected);
    }

    let metrics = controller.metrics();
    ScenarioResult {
        timeouts,
        rejected,
        max_in_flight: metrics.max_in_flight,
        final_limit: controller.limit(),
    }
}

async fn verify_expired_waiter() {
    let controller = AdmissionController::new(Config {
        initial_limit: 1,
        min_limit: 1,
        max_limit: 1,
        queue_capacity: 4,
        queue_timeout: Duration::from_millis(5),
        sample_window: 8,
        update_interval: Duration::from_secs(1),
        latency_target: Duration::from_millis(50),
    });
    let first = controller.acquire().await.expect("first permit");
    let waiting_controller = controller.clone();
    let waiter = tokio::spawn(async move { waiting_controller.acquire().await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    drop(first);
    let result = waiter.await.expect("waiter task should complete");
    assert!(matches!(result, Err(AdmissionError::DeadlineExceeded)));
    assert_eq!(
        controller.metrics().admitted,
        1,
        "expired waiter was admitted"
    );
}

#[tokio::main]
async fn main() {
    verify_expired_waiter().await;
    let fixed = run_scenario(Policy::Fixed).await;
    let adaptive = run_scenario(Policy::Adaptive).await;

    assert!(fixed.max_in_flight <= 16, "fixed limit was exceeded");
    assert!(
        adaptive.max_in_flight <= 16,
        "adaptive ceiling was exceeded"
    );
    assert!(
        adaptive.timeouts < fixed.timeouts,
        "adaptive policy did not reduce timeouts: adaptive={}, fixed={}",
        adaptive.timeouts,
        fixed.timeouts
    );

    println!("expired_waiter=not_admitted");
    println!(
        "fixed: timeouts={}, rejected={}, max_in_flight={}, final_limit={}",
        fixed.timeouts, fixed.rejected, fixed.max_in_flight, fixed.final_limit
    );
    println!(
        "adaptive: timeouts={}, rejected={}, max_in_flight={}, final_limit={}",
        adaptive.timeouts, adaptive.rejected, adaptive.max_in_flight, adaptive.final_limit
    );
}
