use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Tick = u64;
pub type Token = u64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub owner: String,
    pub token: Token,
    pub expires_at: Tick,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Transition {
    Acquired {
        owner: String,
        token: Token,
        expires_at: Tick,
    },
    Renewed {
        owner: String,
        token: Token,
        expires_at: Tick,
    },
    Expired {
        owner: String,
        token: Token,
        at: Tick,
    },
    Released {
        owner: String,
        token: Token,
        at: Tick,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseError {
    Busy { owner: String, expires_at: Tick },
    NotOwner,
    InvalidTtl,
    TokenExhausted,
}

#[derive(Debug, Default)]
pub struct LeaseCoordinator {
    now: Tick,
    generation: Token,
    lease: Option<Lease>,
    transitions: Vec<Transition>,
}

impl LeaseCoordinator {
    pub fn now(&self) -> Tick {
        self.now
    }
    pub fn lease(&self) -> Option<&Lease> {
        self.lease.as_ref()
    }
    pub fn transitions(&self) -> &[Transition] {
        &self.transitions
    }

    pub fn advance_to(&mut self, now: Tick) -> Result<(), &'static str> {
        if now < self.now {
            return Err("virtual clock cannot move backwards");
        }
        self.now = now;
        self.expire_if_due();
        Ok(())
    }

    fn expire_if_due(&mut self) {
        if self
            .lease
            .as_ref()
            .is_some_and(|l| self.now >= l.expires_at)
        {
            let lease = self.lease.take().expect("checked above");
            self.transitions.push(Transition::Expired {
                owner: lease.owner,
                token: lease.token,
                at: self.now,
            });
        }
    }

    pub fn acquire(&mut self, owner: impl Into<String>, ttl: Tick) -> Result<Lease, LeaseError> {
        if ttl == 0 {
            return Err(LeaseError::InvalidTtl);
        }
        self.expire_if_due();
        if let Some(l) = &self.lease {
            return Err(LeaseError::Busy {
                owner: l.owner.clone(),
                expires_at: l.expires_at,
            });
        }
        let token = self
            .generation
            .checked_add(1)
            .ok_or(LeaseError::TokenExhausted)?;
        let expires_at = self.now.checked_add(ttl).ok_or(LeaseError::InvalidTtl)?;
        let lease = Lease {
            owner: owner.into(),
            token,
            expires_at,
        };
        self.generation = token;
        self.transitions.push(Transition::Acquired {
            owner: lease.owner.clone(),
            token,
            expires_at,
        });
        self.lease = Some(lease.clone());
        Ok(lease)
    }

    pub fn renew(&mut self, owner: &str, token: Token, ttl: Tick) -> Result<Lease, LeaseError> {
        if ttl == 0 {
            return Err(LeaseError::InvalidTtl);
        }
        self.expire_if_due();
        let current = self.lease.as_mut().ok_or(LeaseError::NotOwner)?;
        if current.owner != owner || current.token != token {
            return Err(LeaseError::NotOwner);
        }
        let expires_at = self.now.checked_add(ttl).ok_or(LeaseError::InvalidTtl)?;
        current.expires_at = expires_at;
        let lease = current.clone();
        self.transitions.push(Transition::Renewed {
            owner: owner.to_owned(),
            token,
            expires_at,
        });
        Ok(lease)
    }

    pub fn release(&mut self, owner: &str, token: Token) -> Result<(), LeaseError> {
        self.expire_if_due();
        let current = self.lease.as_ref().ok_or(LeaseError::NotOwner)?;
        if current.owner != owner || current.token != token {
            return Err(LeaseError::NotOwner);
        }
        let lease = self.lease.take().expect("lease was checked");
        self.transitions.push(Transition::Released {
            owner: lease.owner,
            token,
            at: self.now,
        });
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteRecord {
    pub token: Token,
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteDecision {
    Accepted,
    IdempotentRetry,
    RejectedStale { current_token: Token },
    RejectedConflict { token: Token },
}

/// Equal-token requests are idempotent only when key and value match the first accepted write.
#[derive(Debug, Default)]
pub struct WriteGuard {
    highest_token: Token,
    writes: BTreeMap<String, WriteRecord>,
}
impl WriteGuard {
    pub fn highest_token(&self) -> Token {
        self.highest_token
    }
    /// Advance the storage fence when the coordinator issues a newer lease.
    pub fn observe_generation(&mut self, token: Token) {
        self.highest_token = self.highest_token.max(token);
    }
    pub fn writes(&self) -> &BTreeMap<String, WriteRecord> {
        &self.writes
    }
    pub fn commit(
        &mut self,
        token: Token,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> WriteDecision {
        let key = key.into();
        let value = value.into();
        if token < self.highest_token {
            return WriteDecision::RejectedStale {
                current_token: self.highest_token,
            };
        }
        if token == self.highest_token {
            if !self.writes.values().any(|record| record.token == token) {
                self.writes
                    .insert(key.clone(), WriteRecord { token, key, value });
                return WriteDecision::Accepted;
            }
            return match self.writes.get(&key) {
                Some(old) if old.value == value => WriteDecision::IdempotentRetry,
                _ => WriteDecision::RejectedConflict { token },
            };
        }
        self.highest_token = token;
        self.writes
            .insert(key.clone(), WriteRecord { token, key, value });
        WriteDecision::Accepted
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Acquire {
        at: Tick,
        owner: String,
        ttl: Tick,
    },
    Renew {
        at: Tick,
        owner: String,
        token: Token,
        ttl: Tick,
    },
    Release {
        at: Tick,
        owner: String,
        token: Token,
    },
    Write {
        at: Tick,
        token: Token,
        key: String,
        value: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplayRow {
    pub index: usize,
    pub at: Tick,
    pub action: String,
    pub outcome: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplayReport {
    pub transitions: Vec<Transition>,
    pub rows: Vec<ReplayRow>,
    pub accepted_writes: Vec<WriteRecord>,
    pub rejected_writes: usize,
    pub invariant_violations: Vec<String>,
}

pub fn replay(events: &[Event]) -> ReplayReport {
    let mut coordinator = LeaseCoordinator::default();
    let mut guard = WriteGuard::default();
    let mut rows = Vec::new();
    let mut accepted_writes = Vec::new();
    let mut rejected_writes = 0;
    let mut invariant_violations = Vec::new();
    for (i, event) in events.iter().enumerate() {
        let at = match event {
            Event::Acquire { at, .. }
            | Event::Renew { at, .. }
            | Event::Release { at, .. }
            | Event::Write { at, .. } => *at,
        };
        let action = match event {
            Event::Acquire { .. } => "acquire",
            Event::Renew { .. } => "renew",
            Event::Release { .. } => "release",
            Event::Write { .. } => "write",
        }
        .to_owned();
        let outcome = match coordinator.advance_to(at) {
            Err(e) => {
                invariant_violations.push(format!("event {i}: {e}"));
                rows.push(ReplayRow {
                    index: i,
                    at,
                    action,
                    outcome: "clock_error".into(),
                });
                continue;
            }
            Ok(()) => match event {
                Event::Acquire { owner, ttl, .. } => coordinator
                    .acquire(owner.clone(), *ttl)
                    .map(|l| {
                        guard.observe_generation(l.token);
                        format!("acquired token={} expires_at={}", l.token, l.expires_at)
                    })
                    .unwrap_or_else(|e| format!("rejected {e:?}")),
                Event::Renew {
                    owner, token, ttl, ..
                } => coordinator
                    .renew(owner, *token, *ttl)
                    .map(|l| format!("renewed token={} expires_at={}", l.token, l.expires_at))
                    .unwrap_or_else(|e| format!("rejected {e:?}")),
                Event::Release { owner, token, .. } => coordinator
                    .release(owner, *token)
                    .map(|()| format!("released token={token}"))
                    .unwrap_or_else(|e| format!("rejected {e:?}")),
                Event::Write {
                    token, key, value, ..
                } => match guard.commit(*token, key.clone(), value.clone()) {
                    WriteDecision::Accepted => {
                        accepted_writes.push(WriteRecord {
                            token: *token,
                            key: key.clone(),
                            value: value.clone(),
                        });
                        format!("accepted token={token}")
                    }
                    WriteDecision::IdempotentRetry => format!("idempotent_retry token={token}"),
                    WriteDecision::RejectedStale { current_token } => {
                        rejected_writes += 1;
                        format!("rejected_stale token={token} current={current_token}")
                    }
                    WriteDecision::RejectedConflict { token } => {
                        rejected_writes += 1;
                        format!("rejected_conflict token={token}")
                    }
                },
            },
        };
        if let Event::Write { token, .. } = event {
            if *token < guard.highest_token() && outcome.starts_with("accepted") {
                invariant_violations.push(format!("event {i}: stale token accepted"));
            }
        }
        rows.push(ReplayRow {
            index: i,
            at,
            action,
            outcome,
        });
    }
    ReplayReport {
        transitions: coordinator.transitions().to_vec(),
        rows,
        accepted_writes,
        rejected_writes,
        invariant_violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expiry_issues_new_generation_and_stale_writer_is_rejected() {
        let events = vec![
            Event::Acquire {
                at: 0,
                owner: "old".into(),
                ttl: 5,
            },
            Event::Write {
                at: 1,
                token: 1,
                key: "x".into(),
                value: "old".into(),
            },
            Event::Acquire {
                at: 6,
                owner: "new".into(),
                ttl: 5,
            },
            Event::Write {
                at: 7,
                token: 1,
                key: "x".into(),
                value: "late".into(),
            },
            Event::Write {
                at: 8,
                token: 2,
                key: "x".into(),
                value: "new".into(),
            },
        ];
        let report = replay(&events);
        assert_eq!(report.rows[3].outcome, "rejected_stale token=1 current=2");
        assert_eq!(report.rows[4].outcome, "accepted token=2");
        assert!(report.invariant_violations.is_empty());
        assert_eq!(report.transitions.len(), 3);
    }
    #[test]
    fn equal_token_retry_is_idempotent_only_for_same_key_and_value() {
        let mut guard = WriteGuard::default();
        assert_eq!(guard.commit(4, "a", "v"), WriteDecision::Accepted);
        assert_eq!(guard.commit(4, "a", "v"), WriteDecision::IdempotentRetry);
        assert_eq!(
            guard.commit(4, "a", "changed"),
            WriteDecision::RejectedConflict { token: 4 }
        );
        assert_eq!(
            guard.commit(4, "b", "v"),
            WriteDecision::RejectedConflict { token: 4 }
        );
    }
    #[test]
    fn clock_is_monotonic_and_lease_expires_at_boundary() {
        let mut c = LeaseCoordinator::default();
        c.acquire("a", 3).unwrap();
        assert!(c.advance_to(2).is_ok());
        assert!(c.advance_to(1).is_err());
        c.advance_to(3).unwrap();
        assert!(c.lease().is_none());
        assert!(matches!(c.acquire("b", 1), Ok(Lease { token: 2, .. })));
    }
}
