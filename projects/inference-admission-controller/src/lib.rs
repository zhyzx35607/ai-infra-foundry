use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub tenant: String,
    pub prompt_tokens: u64,
    pub max_generation_tokens: u64,
    /// Positive values are higher priority; zero is the normal priority.
    #[serde(default)]
    pub priority: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TenantBudget {
    pub token_limit: u64,
    pub max_context_tokens: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Capacity {
    pub total_tokens: u64,
    pub estimated_tokens_per_second: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueuePolicy {
    Queue,
    Reject,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "decision", content = "detail")]
pub enum Admission {
    Admitted { reservation_id: u64 },
    Queued { estimated_wait_seconds: u64 },
    Rejected { reason: String },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Active,
    Completed,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Utilization {
    pub reserved_tokens: u64,
    pub peak_reserved_tokens: u64,
    pub active_reservations: usize,
    pub completed_reservations: usize,
    pub cancelled_reservations: usize,
    pub queued_requests: usize,
}

#[derive(Clone, Debug)]
struct Reservation {
    tenant: String,
    amount: u64,
    prompt_tokens: u64,
    generation: u64,
    priority: bool,
    state: State,
}

#[derive(Default)]
struct Ledger {
    next_id: u64,
    reservations: BTreeMap<u64, Reservation>,
    tenant_reserved: BTreeMap<String, u64>,
    queued: Vec<Request>,
    reserved: u64,
    priority_reserved: u64,
    peak: u64,
}

#[derive(Clone)]
pub struct Controller {
    inner: Arc<Mutex<Ledger>>,
    budgets: BTreeMap<String, TenantBudget>,
    capacity: Capacity,
    policy: QueuePolicy,
}

impl Controller {
    pub fn new(
        budgets: BTreeMap<String, TenantBudget>,
        capacity: Capacity,
        policy: QueuePolicy,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Ledger {
                next_id: 1,
                ..Ledger::default()
            })),
            budgets,
            capacity,
            policy,
        }
    }

    pub fn admit(&self, request: Request) -> Admission {
        let Some(budget) = self.budgets.get(&request.tenant) else {
            return Admission::Rejected {
                reason: "unknown_tenant".into(),
            };
        };
        let Some(total) = request
            .prompt_tokens
            .checked_add(request.max_generation_tokens)
        else {
            return Admission::Rejected {
                reason: "token_count_overflow".into(),
            };
        };
        if total > budget.max_context_tokens {
            return Admission::Rejected {
                reason: "context_limit".into(),
            };
        }
        if total > budget.token_limit {
            return Admission::Rejected {
                reason: "tenant_budget".into(),
            };
        }

        let mut ledger = self.inner.lock().expect("ledger poisoned");
        let tenant_used = ledger
            .tenant_reserved
            .get(&request.tenant)
            .copied()
            .unwrap_or(0);
        let tenant_fits = tenant_used
            .checked_add(total)
            .is_some_and(|n| n <= budget.token_limit);
        // Priority may claim all physical capacity. Normal traffic is limited to the
        // capacity left after the currently active higher-priority reservations.
        let available = if request.priority > 0 {
            self.capacity.total_tokens
        } else {
            self.capacity
                .total_tokens
                .saturating_sub(ledger.priority_reserved)
        };
        let capacity_fits = ledger
            .reserved
            .checked_add(total)
            .is_some_and(|n| n <= available);
        if !tenant_fits || !capacity_fits {
            return self.wait_or_reject(&mut ledger, request, total);
        }

        let Some(next_id) = ledger.next_id.checked_add(1) else {
            return Admission::Rejected {
                reason: "reservation_id_exhausted".into(),
            };
        };
        let id = ledger.next_id;
        ledger.next_id = next_id;
        ledger.reserved += total;
        if request.priority > 0 {
            ledger.priority_reserved += total;
        }
        ledger.peak = ledger.peak.max(ledger.reserved);
        *ledger
            .tenant_reserved
            .entry(request.tenant.clone())
            .or_default() += total;
        ledger.reservations.insert(
            id,
            Reservation {
                tenant: request.tenant,
                amount: total,
                prompt_tokens: request.prompt_tokens,
                generation: request.max_generation_tokens,
                priority: request.priority > 0,
                state: State::Active,
            },
        );
        Admission::Admitted { reservation_id: id }
    }

    fn wait_or_reject(&self, ledger: &mut Ledger, request: Request, total: u64) -> Admission {
        match self.policy {
            QueuePolicy::Reject => Admission::Rejected {
                reason: "capacity_unavailable".into(),
            },
            QueuePolicy::Queue => {
                let rate = self.capacity.estimated_tokens_per_second.max(1);
                let wait = ledger
                    .reserved
                    .saturating_add(total)
                    .saturating_sub(self.capacity.total_tokens)
                    .div_ceil(rate);
                ledger.queued.push(request);
                Admission::Queued {
                    estimated_wait_seconds: wait,
                }
            }
        }
    }

    /// Complete an active reservation, releasing unused generation allowance.
    /// Repeated completion or completion after cancellation returns false.
    pub fn complete(&self, id: u64, generated: u64) -> bool {
        let mut ledger = self.inner.lock().expect("ledger poisoned");
        let Some(reservation) = ledger.reservations.get_mut(&id) else {
            return false;
        };
        if reservation.state != State::Active {
            return false;
        }
        let actual = reservation.prompt_tokens + generated.min(reservation.generation);
        let release = reservation.amount - actual;
        reservation.amount = actual;
        reservation.state = State::Completed;
        let tenant = reservation.tenant.clone();
        let priority = reservation.priority;
        ledger.reserved -= release;
        if priority {
            ledger.priority_reserved -= release;
        }
        subtract_tenant(&mut ledger, &tenant, release);
        true
    }

    /// Cancel an active reservation and release all reserved tokens.
    /// Repeated cancellation or cancellation after completion returns false.
    pub fn cancel(&self, id: u64) -> bool {
        let mut ledger = self.inner.lock().expect("ledger poisoned");
        let Some(reservation) = ledger.reservations.get_mut(&id) else {
            return false;
        };
        if reservation.state != State::Active {
            return false;
        }
        reservation.state = State::Cancelled;
        let amount = reservation.amount;
        let tenant = reservation.tenant.clone();
        let priority = reservation.priority;
        ledger.reserved -= amount;
        if priority {
            ledger.priority_reserved -= amount;
        }
        subtract_tenant(&mut ledger, &tenant, amount);
        true
    }

    pub fn state(&self, id: u64) -> Option<State> {
        self.inner
            .lock()
            .ok()?
            .reservations
            .get(&id)
            .map(|r| r.state)
    }

    pub fn utilization(&self) -> Utilization {
        let ledger = self.inner.lock().expect("ledger poisoned");
        Utilization {
            reserved_tokens: ledger.reserved,
            peak_reserved_tokens: ledger.peak,
            active_reservations: ledger
                .reservations
                .values()
                .filter(|r| r.state == State::Active)
                .count(),
            completed_reservations: ledger
                .reservations
                .values()
                .filter(|r| r.state == State::Completed)
                .count(),
            cancelled_reservations: ledger
                .reservations
                .values()
                .filter(|r| r.state == State::Cancelled)
                .count(),
            queued_requests: ledger.queued.len(),
        }
    }

    pub fn queued(&self) -> Vec<Request> {
        self.inner.lock().expect("ledger poisoned").queued.clone()
    }
}

fn subtract_tenant(ledger: &mut Ledger, tenant: &str, amount: u64) {
    if let Some(used) = ledger.tenant_reserved.get_mut(tenant) {
        *used -= amount;
        if *used == 0 {
            ledger.tenant_reserved.remove(tenant);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn controller(capacity: u64, policy: QueuePolicy) -> Controller {
        Controller::new(
            BTreeMap::from([
                (
                    "t".into(),
                    TenantBudget {
                        token_limit: 100,
                        max_context_tokens: 80,
                    },
                ),
                (
                    "small".into(),
                    TenantBudget {
                        token_limit: 20,
                        max_context_tokens: 10,
                    },
                ),
            ]),
            Capacity {
                total_tokens: capacity,
                estimated_tokens_per_second: 10,
            },
            policy,
        )
    }
    fn req(tenant: &str, prompt: u64, generation: u64, priority: i32) -> Request {
        Request {
            id: "r".into(),
            tenant: tenant.into(),
            prompt_tokens: prompt,
            max_generation_tokens: generation,
            priority,
        }
    }
    fn admitted(decision: Admission) -> u64 {
        match decision {
            Admission::Admitted { reservation_id } => reservation_id,
            other => panic!("expected admission, got {other:?}"),
        }
    }

    #[test]
    fn enforces_context_budget_and_priority_capacity() {
        let c = controller(100, QueuePolicy::Reject);
        assert_eq!(
            c.admit(req("small", 6, 5, 0)),
            Admission::Rejected {
                reason: "context_limit".into()
            }
        );
        assert_eq!(
            c.admit(req("missing", 1, 1, 0)),
            Admission::Rejected {
                reason: "unknown_tenant".into()
            }
        );

        let c = controller(100, QueuePolicy::Reject);
        let _normal = admitted(c.admit(req("t", 80, 0, 0)));
        assert_eq!(
            c.admit(req("t", 20, 0, 1)),
            Admission::Admitted { reservation_id: 2 }
        );
        assert_eq!(
            c.admit(req("t", 1, 0, 0)),
            Admission::Rejected {
                reason: "capacity_unavailable".into()
            }
        );
        assert!(c.cancel(1));
        assert_eq!(
            c.admit(req("t", 1, 0, 0)),
            Admission::Admitted { reservation_id: 3 }
        );
    }

    #[test]
    fn completion_and_cancellation_are_idempotent_and_counted() {
        let c = controller(100, QueuePolicy::Reject);
        let completed = admitted(c.admit(req("t", 20, 30, 0)));
        let cancelled = admitted(c.admit(req("t", 10, 5, 0)));
        assert!(c.complete(completed, 7));
        assert!(!c.complete(completed, 7));
        assert!(!c.cancel(completed));
        assert!(c.cancel(cancelled));
        assert!(!c.cancel(cancelled));
        assert!(!c.complete(cancelled, 0));
        assert_eq!(c.state(completed), Some(State::Completed));
        assert_eq!(c.state(cancelled), Some(State::Cancelled));
        assert_eq!(
            c.utilization(),
            Utilization {
                reserved_tokens: 27,
                peak_reserved_tokens: 65,
                active_reservations: 0,
                completed_reservations: 1,
                cancelled_reservations: 1,
                queued_requests: 0,
            }
        );
    }

    #[test]
    fn concurrent_admission_never_oversubscribes() {
        let c = controller(100, QueuePolicy::Reject);
        let workers: Vec<_> = (0..20)
            .map(|_| {
                let c = c.clone();
                thread::spawn(move || c.admit(req("t", 10, 0, 0)))
            })
            .collect();
        let admitted_count = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .filter(|result| matches!(result, Admission::Admitted { .. }))
            .count();
        let usage = c.utilization();
        assert_eq!(admitted_count, 10);
        assert_eq!(usage.reserved_tokens, 100);
        assert_eq!(usage.active_reservations, 10);
        assert_eq!(usage.peak_reserved_tokens, 100);
    }
}
