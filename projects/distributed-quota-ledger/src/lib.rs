use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

pub type Timestamp = u64;
pub type Usage = BTreeMap<String, u64>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Identity(pub Vec<String>);

impl Identity {
    #[must_use]
    pub fn new(parts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self(parts.into_iter().map(Into::into).collect())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaPolicy {
    pub id: String,
    /// Identity prefix to which this policy applies, such as `["tenant", "acme"]`.
    pub identity_prefix: Vec<String>,
    pub dimension: String,
    pub limit: u64,
    pub window_seconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaRequest {
    pub id: String,
    pub identity: Identity,
    pub requested: Usage,
    pub now: Timestamp,
    pub reservation_ttl_seconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionDecision {
    pub policy_id: String,
    pub dimension: String,
    pub scope: Vec<String>,
    pub limit: u64,
    pub used: u64,
    pub requested: u64,
    pub remaining: u64,
    pub admitted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionDecision {
    pub admitted: bool,
    pub binding: Option<DimensionDecision>,
    pub dimensions: Vec<DimensionDecision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub id: String,
    pub expires_at: Timestamp,
    pub reserved: Usage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedgerError {
    InvalidPolicy(String),
    InvalidRequest(String),
    DuplicateReservation(String),
    UnknownReservation(String),
    AlreadyFinalized(String),
    ActualUsageOverLimit(String),
}

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for LedgerError {}

/// Storage adapters must make each lifecycle operation linearizable. `reserve`
/// must check all applicable counters and persist the hold as one transaction.
pub trait QuotaStore: Send + Sync {
    #[allow(clippy::missing_errors_doc)]
    fn evaluate(&self, request: &QuotaRequest) -> Result<AdmissionDecision, LedgerError>;
    #[allow(clippy::missing_errors_doc)]
    fn reserve(
        &self,
        request: &QuotaRequest,
    ) -> Result<Result<Reservation, AdmissionDecision>, LedgerError>;
    #[allow(clippy::missing_errors_doc)]
    fn commit(
        &self,
        reservation_id: &str,
        actual: Usage,
        now: Timestamp,
    ) -> Result<(), LedgerError>;
    #[allow(clippy::missing_errors_doc)]
    fn release(&self, reservation_id: &str, now: Timestamp) -> Result<(), LedgerError>;
    #[allow(clippy::missing_errors_doc)]
    fn expire(&self, now: Timestamp) -> Result<usize, LedgerError>;
}

#[derive(Clone)]
pub struct MemoryStore {
    inner: Arc<Mutex<State>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CounterKey {
    policy_id: String,
    scope: Vec<String>,
    window: Timestamp,
}

#[derive(Clone, Debug)]
struct StoredReservation {
    reservation: Reservation,
    keys: BTreeMap<String, Vec<CounterKey>>,
    state: ReservationState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReservationState {
    Active,
    Committed,
    Released,
    Expired,
}

#[derive(Default)]
struct State {
    policies: Vec<QuotaPolicy>,
    counters: HashMap<CounterKey, u64>,
    reservations: HashMap<String, StoredReservation>,
}

impl MemoryStore {
    #[allow(clippy::missing_errors_doc)]
    pub fn new(policies: Vec<QuotaPolicy>) -> Result<Self, LedgerError> {
        let mut ids = std::collections::HashSet::new();
        for policy in &policies {
            if policy.id.is_empty()
                || policy.dimension.is_empty()
                || policy.window_seconds == 0
                || !ids.insert(policy.id.clone())
            {
                return Err(LedgerError::InvalidPolicy(policy.id.clone()));
            }
        }
        Ok(Self {
            inner: Arc::new(Mutex::new(State {
                policies,
                ..State::default()
            })),
        })
    }

    fn expire_locked(state: &mut State, now: Timestamp) -> usize {
        let expired: Vec<String> = state
            .reservations
            .iter()
            .filter(|(_, value)| {
                value.state == ReservationState::Active && value.reservation.expires_at <= now
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &expired {
            if let Some(stored) = state.reservations.get_mut(id) {
                for (dimension, amount) in &stored.reservation.reserved {
                    if let Some(keys) = stored.keys.get(dimension) {
                        for key in keys {
                            decrement(&mut state.counters, key, *amount);
                        }
                    }
                }
                stored.state = ReservationState::Expired;
            }
        }
        expired.len()
    }

    fn decision(
        state: &State,
        request: &QuotaRequest,
    ) -> Result<(AdmissionDecision, BTreeMap<String, Vec<CounterKey>>), LedgerError> {
        if request.id.is_empty()
            || request.identity.0.is_empty()
            || request.reservation_ttl_seconds == 0
        {
            return Err(LedgerError::InvalidRequest(request.id.clone()));
        }
        let mut dimensions = Vec::new();
        let mut keys_by_dimension: BTreeMap<String, Vec<CounterKey>> = BTreeMap::new();
        for (dimension, amount) in &request.requested {
            let applicable: Vec<&QuotaPolicy> = state
                .policies
                .iter()
                .filter(|policy| {
                    policy.dimension == *dimension
                        && request.identity.0.starts_with(&policy.identity_prefix)
                })
                .collect();
            if applicable.is_empty() {
                return Err(LedgerError::InvalidRequest(format!(
                    "no policy for {dimension}"
                )));
            }
            for policy in applicable {
                let window = request.now / policy.window_seconds * policy.window_seconds;
                let key = CounterKey {
                    policy_id: policy.id.clone(),
                    scope: policy.identity_prefix.clone(),
                    window,
                };
                let used = state.counters.get(&key).copied().unwrap_or(0);
                let remaining = policy.limit.saturating_sub(used);
                dimensions.push(DimensionDecision {
                    policy_id: policy.id.clone(),
                    dimension: dimension.clone(),
                    scope: policy.identity_prefix.clone(),
                    limit: policy.limit,
                    used,
                    requested: *amount,
                    remaining,
                    admitted: *amount <= remaining,
                });
                keys_by_dimension
                    .entry(dimension.clone())
                    .or_default()
                    .push(key);
            }
        }
        let binding = dimensions
            .iter()
            .filter(|decision| !decision.admitted)
            .min_by_key(|decision| decision.remaining)
            .cloned();
        Ok((
            AdmissionDecision {
                admitted: binding.is_none(),
                binding,
                dimensions,
            },
            keys_by_dimension,
        ))
    }
}

fn decrement(counters: &mut HashMap<CounterKey, u64>, key: &CounterKey, amount: u64) {
    if let Some(value) = counters.get_mut(key) {
        *value = value.saturating_sub(amount);
        if *value == 0 {
            counters.remove(key);
        }
    }
}

impl QuotaStore for MemoryStore {
    fn evaluate(&self, request: &QuotaRequest) -> Result<AdmissionDecision, LedgerError> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| LedgerError::InvalidRequest("store poisoned".into()))?;
        Self::expire_locked(&mut state, request.now);
        Ok(Self::decision(&state, request)?.0)
    }

    fn reserve(
        &self,
        request: &QuotaRequest,
    ) -> Result<Result<Reservation, AdmissionDecision>, LedgerError> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| LedgerError::InvalidRequest("store poisoned".into()))?;
        Self::expire_locked(&mut state, request.now);
        if state.reservations.contains_key(&request.id) {
            return Err(LedgerError::DuplicateReservation(request.id.clone()));
        }
        let (decision, keys) = Self::decision(&state, request)?;
        if !decision.admitted {
            return Ok(Err(decision));
        }
        for (dimension, amount) in &request.requested {
            if let Some(dimension_keys) = keys.get(dimension) {
                for key in dimension_keys {
                    *state.counters.entry(key.clone()).or_default() += *amount;
                }
            }
        }
        let reservation = Reservation {
            id: request.id.clone(),
            expires_at: request.now.saturating_add(request.reservation_ttl_seconds),
            reserved: request.requested.clone(),
        };
        state.reservations.insert(
            request.id.clone(),
            StoredReservation {
                reservation: reservation.clone(),
                keys,
                state: ReservationState::Active,
            },
        );
        Ok(Ok(reservation))
    }

    fn commit(
        &self,
        reservation_id: &str,
        actual: Usage,
        now: Timestamp,
    ) -> Result<(), LedgerError> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| LedgerError::InvalidRequest("store poisoned".into()))?;
        Self::expire_locked(&mut state, now);
        let Some(stored) = state.reservations.get(reservation_id).cloned() else {
            return Err(LedgerError::UnknownReservation(reservation_id.into()));
        };
        if stored.state != ReservationState::Active {
            return Err(LedgerError::AlreadyFinalized(reservation_id.into()));
        }
        for (dimension, amount) in &actual {
            if !stored.keys.contains_key(dimension) {
                return Err(LedgerError::InvalidRequest(format!(
                    "actual usage contains unreserved dimension {dimension}"
                )));
            }
            let reserved = stored
                .reservation
                .reserved
                .get(dimension)
                .copied()
                .unwrap_or(0);
            let additional = amount.saturating_sub(reserved);
            if additional > 0 {
                if let Some(keys) = stored.keys.get(dimension) {
                    for key in keys {
                        let current = state.counters.get(key).copied().unwrap_or(0);
                        let limit = state
                            .policies
                            .iter()
                            .find(|policy| policy.id == key.policy_id)
                            .expect("reservation policy remains configured")
                            .limit;
                        if additional > limit.saturating_sub(current) {
                            return Err(LedgerError::ActualUsageOverLimit(dimension.clone()));
                        }
                    }
                }
            }
        }
        for (dimension, amount) in &actual {
            let reserved = stored
                .reservation
                .reserved
                .get(dimension)
                .copied()
                .unwrap_or(0);
            let additional = amount.saturating_sub(reserved);
            if additional > 0 {
                if let Some(keys) = stored.keys.get(dimension) {
                    for key in keys {
                        *state.counters.entry(key.clone()).or_default() += additional;
                    }
                }
            }
        }
        for (dimension, reserved) in &stored.reservation.reserved {
            let consumed = actual.get(dimension).copied().unwrap_or(0);
            let released = reserved.saturating_sub(consumed);
            if released > 0 {
                if let Some(keys) = stored.keys.get(dimension) {
                    for key in keys {
                        decrement(&mut state.counters, key, released);
                    }
                }
            }
        }
        state
            .reservations
            .get_mut(reservation_id)
            .expect("reservation checked")
            .state = ReservationState::Committed;
        Ok(())
    }

    fn release(&self, reservation_id: &str, now: Timestamp) -> Result<(), LedgerError> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| LedgerError::InvalidRequest("store poisoned".into()))?;
        Self::expire_locked(&mut state, now);
        let Some(stored) = state.reservations.get(reservation_id).cloned() else {
            return Err(LedgerError::UnknownReservation(reservation_id.into()));
        };
        if stored.state != ReservationState::Active {
            return Err(LedgerError::AlreadyFinalized(reservation_id.into()));
        }
        for (dimension, amount) in &stored.reservation.reserved {
            if let Some(keys) = stored.keys.get(dimension) {
                for key in keys {
                    decrement(&mut state.counters, key, *amount);
                }
            }
        }
        state
            .reservations
            .get_mut(reservation_id)
            .expect("reservation checked")
            .state = ReservationState::Released;
        Ok(())
    }

    fn expire(&self, now: Timestamp) -> Result<usize, LedgerError> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| LedgerError::InvalidRequest("store poisoned".into()))?;
        Ok(Self::expire_locked(&mut state, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn store(limit: u64) -> MemoryStore {
        MemoryStore::new(vec![QuotaPolicy {
            id: "tenant-requests".into(),
            identity_prefix: vec!["tenant".into(), "acme".into()],
            dimension: "requests".into(),
            limit,
            window_seconds: 60,
        }])
        .unwrap()
    }
    fn request(id: &str, amount: u64, now: u64) -> QuotaRequest {
        QuotaRequest {
            id: id.into(),
            identity: Identity::new(["tenant", "acme", "user-1"]),
            requested: BTreeMap::from([("requests".into(), amount)]),
            now,
            reservation_ttl_seconds: 10,
        }
    }

    #[test]
    fn concurrent_reservations_never_over_admit() {
        let store = store(10);
        let workers: Vec<_> = (0..20)
            .map(|index| {
                let store = store.clone();
                thread::spawn(move || {
                    store
                        .reserve(&request(&format!("r{index}"), 1, 1))
                        .unwrap()
                        .is_ok()
                })
            })
            .collect();
        assert_eq!(
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .filter(|admitted| *admitted)
                .count(),
            10
        );
    }

    #[test]
    fn commit_release_and_expiry_reconcile_holds() {
        let store = store(10);
        store.reserve(&request("commit", 5, 1)).unwrap().unwrap();
        store
            .commit("commit", BTreeMap::from([("requests".into(), 3)]), 2)
            .unwrap();
        assert!(matches!(
            store.commit("commit", Usage::new(), 2),
            Err(LedgerError::AlreadyFinalized(_))
        ));
        store.reserve(&request("release", 4, 2)).unwrap().unwrap();
        store.release("release", 3).unwrap();
        assert!(matches!(
            store.release("release", 3),
            Err(LedgerError::AlreadyFinalized(_))
        ));
        store
            .reserve(&request("larger-actual", 3, 3))
            .unwrap()
            .unwrap();
        store
            .commit("larger-actual", BTreeMap::from([("requests".into(), 4)]), 4)
            .unwrap();
        let remaining = store.evaluate(&request("check", 1, 4)).unwrap();
        assert_eq!(remaining.dimensions[0].remaining, 3);
        store.reserve(&request("abandoned", 3, 4)).unwrap().unwrap();
        assert_eq!(store.expire(14).unwrap(), 1);
        assert!(store.reserve(&request("after", 3, 14)).unwrap().is_ok());
    }

    #[test]
    fn reports_binding_policy_and_remaining_budget_across_dimensions() {
        let store = MemoryStore::new(vec![
            QuotaPolicy {
                id: "tenant-token".into(),
                identity_prefix: vec!["tenant".into(), "acme".into()],
                dimension: "tokens".into(),
                limit: 9,
                window_seconds: 60,
            },
            QuotaPolicy {
                id: "user-requests".into(),
                identity_prefix: vec!["tenant".into(), "acme".into(), "user-1".into()],
                dimension: "requests".into(),
                limit: 1,
                window_seconds: 60,
            },
        ])
        .unwrap();
        let multi = |id: &str| QuotaRequest {
            id: id.into(),
            identity: Identity::new(["tenant", "acme", "user-1"]),
            requested: BTreeMap::from([("tokens".into(), 4), ("requests".into(), 1)]),
            now: 0,
            reservation_ttl_seconds: 10,
        };
        store.reserve(&multi("one")).unwrap().unwrap();
        let decision = store.evaluate(&multi("two")).unwrap();
        assert!(!decision.admitted);
        assert_eq!(decision.binding.unwrap().policy_id, "user-requests");
        assert_eq!(
            decision
                .dimensions
                .iter()
                .find(|item| item.dimension == "tokens")
                .unwrap()
                .remaining,
            5
        );
    }
}
