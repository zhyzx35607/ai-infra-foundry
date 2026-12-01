use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

#[derive(Clone, Debug)]
pub struct Config {
    pub initial_limit: usize,
    pub min_limit: usize,
    pub max_limit: usize,
    pub queue_capacity: usize,
    pub queue_timeout: Duration,
    pub sample_window: usize,
    pub update_interval: Duration,
    pub latency_target: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            initial_limit: 32,
            min_limit: 1,
            max_limit: 256,
            queue_capacity: 128,
            queue_timeout: Duration::from_millis(100),
            sample_window: 64,
            update_interval: Duration::from_millis(250),
            latency_target: Duration::from_millis(200),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics {
    pub in_flight: usize,
    pub limit: usize,
    pub admitted: u64,
    pub queued: u64,
    pub rejected: u64,
    pub expired: u64,
    pub max_in_flight: usize,
    pub latency_total_micros: u128,
    pub latency_samples: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionError {
    QueueFull,
    DeadlineExceeded,
}

struct State {
    in_flight: usize,
    limit: usize,
    admitted: u64,
    queued: u64,
    rejected: u64,
    expired: u64,
    max_in_flight: usize,
    waiters: VecDeque<u64>,
    next_waiter: u64,
    samples: VecDeque<(Duration, bool)>,
    last_update: Instant,
    latency_total_micros: u128,
    latency_samples: u64,
}

struct Inner {
    config: Config,
    state: Mutex<State>,
    notify: Arc<Notify>,
}

#[derive(Clone)]
pub struct AdmissionController {
    inner: Arc<Inner>,
}

impl AdmissionController {
    pub fn new(config: Config) -> Self {
        assert!(
            config.min_limit > 0
                && config.min_limit <= config.initial_limit
                && config.initial_limit <= config.max_limit
        );
        assert!(
            config.queue_timeout > Duration::ZERO
                && config.update_interval > Duration::ZERO
                && config.sample_window > 0
        );
        let now = Instant::now();
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    in_flight: 0,
                    limit: config.initial_limit,
                    admitted: 0,
                    queued: 0,
                    rejected: 0,
                    expired: 0,
                    max_in_flight: 0,
                    waiters: VecDeque::new(),
                    next_waiter: 0,
                    samples: VecDeque::new(),
                    last_update: now,
                    latency_total_micros: 0,
                    latency_samples: 0,
                }),
                config,
                notify: Arc::new(Notify::new()),
            }),
        }
    }

    pub async fn acquire(&self) -> Result<Permit, AdmissionError> {
        let deadline = Instant::now() + self.inner.config.queue_timeout;
        let mut waiter = None;
        loop {
            let notified = Arc::clone(&self.inner.notify).notified_owned();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut state = self.inner.state.lock().expect("admission state poisoned");
                if waiter.is_none() && state.waiters.is_empty() && state.in_flight < state.limit {
                    state.in_flight += 1;
                    state.admitted += 1;
                    state.max_in_flight = state.max_in_flight.max(state.in_flight);
                    return Ok(Permit {
                        inner: self.inner.clone(),
                    });
                }
                if waiter.is_none() {
                    if state.waiters.len() >= self.inner.config.queue_capacity {
                        state.rejected += 1;
                        return Err(AdmissionError::QueueFull);
                    }
                    let waiter_id = state.next_waiter;
                    state.next_waiter = state.next_waiter.wrapping_add(1);
                    state.waiters.push_back(waiter_id);
                    state.queued += 1;
                    waiter = Some(WaiterRegistration {
                        inner: self.inner.clone(),
                        id: waiter_id,
                        active: true,
                    });
                }
                if state.waiters.front() == waiter.as_ref().map(|registration| &registration.id)
                    && state.in_flight < state.limit
                {
                    state.waiters.pop_front();
                    state.in_flight += 1;
                    state.admitted += 1;
                    state.max_in_flight = state.max_in_flight.max(state.in_flight);
                    if let Some(registration) = waiter.as_mut() {
                        registration.active = false;
                    }
                    waiter.take();
                    self.inner.notify.notify_waiters();
                    return Ok(Permit {
                        inner: self.inner.clone(),
                    });
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                if let Some(registration) = waiter.take() {
                    let mut state = self.inner.state.lock().expect("admission state poisoned");
                    if let Some(position) = state
                        .waiters
                        .iter()
                        .position(|candidate| *candidate == registration.id)
                    {
                        state.waiters.remove(position);
                        state.expired += 1;
                        drop(state);
                        drop(registration);
                        self.inner.notify.notify_waiters();
                        return Err(AdmissionError::DeadlineExceeded);
                    }
                }
            }
        }
    }

    pub fn record_latency(&self, latency: Duration, timed_out: bool) {
        let mut state = self.inner.state.lock().expect("admission state poisoned");
        state.samples.push_back((latency, timed_out));
        state.latency_total_micros += latency.as_micros();
        state.latency_samples += 1;
        if state.samples.len() > self.inner.config.sample_window {
            state.samples.pop_front();
        }
        let now = Instant::now();
        if now.duration_since(state.last_update) >= self.inner.config.update_interval {
            let bad = state
                .samples
                .iter()
                .filter(|(duration, timeout)| {
                    *timeout || *duration > self.inner.config.latency_target
                })
                .count();
            if bad * 4 >= state.samples.len().max(1) {
                state.limit = (state.limit / 2).max(self.inner.config.min_limit);
            } else if bad == 0 {
                state.limit = (state.limit + 1).min(self.inner.config.max_limit);
            }
            state.last_update = now;
        }
        drop(state);
        self.inner.notify.notify_waiters();
    }

    pub fn limit(&self) -> usize {
        self.inner
            .state
            .lock()
            .expect("admission state poisoned")
            .limit
    }

    pub fn metrics(&self) -> Metrics {
        let state = self.inner.state.lock().expect("admission state poisoned");
        Metrics {
            in_flight: state.in_flight,
            limit: state.limit,
            admitted: state.admitted,
            queued: state.queued,
            rejected: state.rejected,
            expired: state.expired,
            max_in_flight: state.max_in_flight,
            latency_total_micros: state.latency_total_micros,
            latency_samples: state.latency_samples,
        }
    }
}

pub struct Permit {
    inner: Arc<Inner>,
}

struct WaiterRegistration {
    inner: Arc<Inner>,
    id: u64,
    active: bool,
}

impl Drop for WaiterRegistration {
    fn drop(&mut self) {
        if self.active {
            let mut state = self.inner.state.lock().expect("admission state poisoned");
            if let Some(position) = state
                .waiters
                .iter()
                .position(|candidate| *candidate == self.id)
            {
                state.waiters.remove(position);
                drop(state);
                self.inner.notify.notify_waiters();
            }
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock().expect("admission state poisoned");
        state.in_flight -= 1;
        drop(state);
        self.inner.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::sleep;

    fn config() -> Config {
        Config {
            initial_limit: 1,
            min_limit: 1,
            max_limit: 4,
            queue_capacity: 2,
            queue_timeout: Duration::from_millis(30),
            sample_window: 8,
            update_interval: Duration::from_secs(60),
            latency_target: Duration::from_millis(10),
        }
    }

    #[tokio::test]
    async fn bounds_admission_and_expires_waiter() {
        let controller = AdmissionController::new(config());
        let permit = controller.acquire().await.unwrap();
        assert!(matches!(
            controller.acquire().await,
            Err(AdmissionError::DeadlineExceeded)
        ));
        assert_eq!(controller.metrics().in_flight, 1);
        drop(permit);
        assert_eq!(controller.metrics().expired, 1);
        let next = controller.acquire().await.unwrap();
        assert_eq!(controller.metrics().max_in_flight, 1);
        drop(next);
    }

    #[tokio::test]
    async fn cancelled_waiter_does_not_consume_queue_slot() {
        let controller = AdmissionController::new(config());
        let held = controller.acquire().await.unwrap();
        let waiting_controller = controller.clone();
        let waiter = tokio::spawn(async move { waiting_controller.acquire().await });
        sleep(Duration::from_millis(2)).await;
        waiter.abort();
        drop(held);
        assert!(controller.acquire().await.is_ok());
    }
}
