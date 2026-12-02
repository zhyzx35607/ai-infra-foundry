use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxRecord {
    pub id: String,
    pub payload: serde_json::Value,
    pub created_at: u64,
    pub max_attempts: u32,
}

impl OutboxRecord {
    pub fn validate(&self) -> Result<(), Error> {
        if self.id.trim().is_empty() {
            return Err(Error::Invalid("event id must not be empty".into()));
        }
        if self.max_attempts == 0 {
            return Err(Error::Invalid("max_attempts must be positive".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseToken {
    pub generation: u64,
    pub owner: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DeliveryState {
    Pending {
        attempts: u32,
        available_at: u64,
    },
    Leased {
        attempts: u32,
        available_at: u64,
        token: LeaseToken,
        expires_at: u64,
    },
    Delivered {
        attempts: u32,
        delivered_at: u64,
    },
    DeadLettered {
        attempts: u32,
        at: u64,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Enqueue {
        record: OutboxRecord,
    },
    Claim {
        id: String,
        token: LeaseToken,
        now: u64,
        lease_until: u64,
    },
    Renew {
        id: String,
        token: LeaseToken,
        now: u64,
        lease_until: u64,
    },
    Acknowledge {
        id: String,
        token: LeaseToken,
        now: u64,
    },
    Retry {
        id: String,
        token: LeaseToken,
        now: u64,
        available_at: u64,
    },
    DeadLetter {
        id: String,
        token: LeaseToken,
        now: u64,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub record: OutboxRecord,
    pub state: DeliveryState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    entries: BTreeMap<String, Entry>,
    next_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(String),
    Missing(String),
    Rejected(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) | Self::Missing(s) | Self::Rejected(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}

impl Engine {
    pub fn apply(&mut self, event: Event) -> Result<(), Error> {
        match event {
            Event::Enqueue { record } => {
                record.validate()?;
                if self.entries.contains_key(&record.id) {
                    return Err(Error::Rejected(format!("duplicate event id {}", record.id)));
                }
                let id = record.id.clone();
                self.entries.insert(
                    id,
                    Entry {
                        record,
                        state: DeliveryState::Pending {
                            attempts: 0,
                            available_at: 0,
                        },
                    },
                );
            }
            Event::Claim {
                id,
                token,
                now,
                lease_until,
            } => {
                if token.owner.trim().is_empty() || lease_until <= now {
                    return Err(Error::Invalid(
                        "claim requires owner and future lease expiry".into(),
                    ));
                }
                let attempts = match self
                    .entries
                    .get(&id)
                    .ok_or_else(|| Error::Missing(format!("unknown event {id}")))?
                    .state
                {
                    DeliveryState::Pending {
                        attempts,
                        available_at,
                    } if now >= available_at => attempts,
                    DeliveryState::Leased {
                        attempts,
                        expires_at,
                        ..
                    } if now >= expires_at => attempts,
                    _ => return Err(Error::Rejected(format!("event {id} is not claimable"))),
                };
                if attempts >= self.entries[&id].record.max_attempts {
                    self.entry_mut(&id)?.state = DeliveryState::DeadLettered {
                        attempts,
                        at: now,
                        reason: "attempt limit reached".into(),
                    };
                    return Ok(());
                }
                self.next_generation = self
                    .next_generation
                    .checked_add(1)
                    .ok_or_else(|| Error::Invalid("lease generation overflow".into()))?;
                let generation = self.next_generation;
                self.entry_mut(&id)?.state = DeliveryState::Leased {
                    attempts: attempts + 1,
                    available_at: 0,
                    token: LeaseToken {
                        generation,
                        owner: token.owner,
                    },
                    expires_at: lease_until,
                };
            }
            Event::Renew {
                id,
                token,
                now,
                lease_until,
            } => {
                let entry = self.entry_mut(&id)?;
                match &mut entry.state {
                    DeliveryState::Leased {
                        token: active,
                        expires_at,
                        ..
                    } if *active == token && now < *expires_at && lease_until > now => {
                        *expires_at = lease_until
                    }
                    _ => return Err(Error::Rejected(format!("stale or expired lease for {id}"))),
                }
            }
            Event::Acknowledge { id, token, now } => {
                let entry = self.entry_mut(&id)?;
                match &entry.state {
                    DeliveryState::Delivered { .. } => return Ok(()),
                    DeliveryState::Leased {
                        token: active,
                        attempts,
                        expires_at,
                        ..
                    } if *active == token && now < *expires_at => {
                        entry.state = DeliveryState::Delivered {
                            attempts: *attempts,
                            delivered_at: now,
                        }
                    }
                    _ => {
                        return Err(Error::Rejected(format!(
                            "stale or expired acknowledgement for {id}"
                        )))
                    }
                }
            }
            Event::Retry {
                id,
                token,
                now,
                available_at,
            } => {
                let entry = self.entry_mut(&id)?;
                let attempts = match &entry.state {
                    DeliveryState::Leased {
                        token: active,
                        attempts,
                        expires_at,
                        ..
                    } if *active == token && now < *expires_at => *attempts,
                    _ => return Err(Error::Rejected(format!("stale or expired retry for {id}"))),
                };
                if attempts >= entry.record.max_attempts {
                    entry.state = DeliveryState::DeadLettered {
                        attempts,
                        at: now,
                        reason: "attempt limit reached".into(),
                    };
                } else {
                    entry.state = DeliveryState::Pending {
                        attempts,
                        available_at,
                    };
                }
            }
            Event::DeadLetter {
                id,
                token,
                now,
                reason,
            } => {
                let entry = self.entry_mut(&id)?;
                let attempts = match &entry.state {
                    DeliveryState::Leased {
                        token: active,
                        attempts,
                        expires_at,
                        ..
                    } if *active == token && now < *expires_at => *attempts,
                    _ => {
                        return Err(Error::Rejected(format!(
                            "stale or expired dead-letter for {id}"
                        )))
                    }
                };
                entry.state = DeliveryState::DeadLettered {
                    attempts,
                    at: now,
                    reason,
                };
            }
        }
        Ok(())
    }

    fn entry_mut(&mut self, id: &str) -> Result<&mut Entry, Error> {
        self.entries
            .get_mut(id)
            .ok_or_else(|| Error::Missing(format!("unknown event {id}")))
    }
    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.get(id)
    }
    pub fn entries(&self) -> impl Iterator<Item = (&String, &Entry)> {
        self.entries.iter()
    }
    pub fn apply_jsonl(&mut self, input: &str) -> Result<(), Error> {
        for (line_no, line) in input.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let event: Event = serde_json::from_str(line)
                .map_err(|e| Error::Invalid(format!("line {}: {e}", line_no + 1)))?;
            self.apply(event)
                .map_err(|e| Error::Rejected(format!("line {}: {e}", line_no + 1)))?;
        }
        Ok(())
    }
    pub fn recover(input: &str) -> Result<Self, Error> {
        let mut engine = Self::default();
        engine.apply_jsonl(input)?;
        Ok(engine)
    }
    pub fn summary(&self) -> Summary {
        let mut s = Summary::default();
        for e in self.entries.values() {
            match e.state {
                DeliveryState::Pending { attempts, .. } => {
                    s.pending += 1;
                    if attempts > 1 {
                        s.retried += 1
                    }
                }
                DeliveryState::Leased { attempts, .. } => {
                    s.pending += 1;
                    if attempts > 1 {
                        s.retried += 1
                    }
                }
                DeliveryState::Delivered { attempts, .. } => {
                    s.delivered += 1;
                    if attempts > 1 {
                        s.retried += 1
                    }
                }
                DeliveryState::DeadLettered { attempts, .. } => {
                    s.dead_lettered += 1;
                    if attempts > 1 {
                        s.retried += 1
                    }
                }
            }
        }
        s
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub pending: usize,
    pub delivered: usize,
    pub retried: usize,
    pub dead_lettered: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(id: &str) -> OutboxRecord {
        OutboxRecord {
            id: id.into(),
            payload: serde_json::json!({"v":1}),
            created_at: 1,
            max_attempts: 2,
        }
    }
    fn token(generation: u64) -> LeaseToken {
        LeaseToken {
            generation,
            owner: "worker".into(),
        }
    }
    #[test]
    fn lease_expiry_fences_old_worker_and_retry_is_monotonic() {
        let mut e = Engine::default();
        e.apply(Event::Enqueue {
            record: record("a"),
        })
        .unwrap();
        e.apply(Event::Claim {
            id: "a".into(),
            token: token(0),
            now: 1,
            lease_until: 5,
        })
        .unwrap();
        assert!(e
            .apply(Event::Acknowledge {
                id: "a".into(),
                token: token(1),
                now: 5
            })
            .is_err());
        e.apply(Event::Claim {
            id: "a".into(),
            token: token(0),
            now: 5,
            lease_until: 9,
        })
        .unwrap();
        assert!(e
            .apply(Event::Acknowledge {
                id: "a".into(),
                token: token(1),
                now: 6
            })
            .is_err());
        e.apply(Event::Retry {
            id: "a".into(),
            token: token(2),
            now: 6,
            available_at: 10,
        })
        .unwrap();
        assert!(matches!(
            e.entry("a").unwrap().state,
            DeliveryState::DeadLettered { attempts: 2, .. }
        ));
    }
    #[test]
    fn duplicate_ack_is_idempotent_and_trace_recovery_is_strict() {
        let mut e = Engine::default();
        e.apply(Event::Enqueue {
            record: record("a"),
        })
        .unwrap();
        e.apply(Event::Claim {
            id: "a".into(),
            token: token(0),
            now: 1,
            lease_until: 4,
        })
        .unwrap();
        e.apply(Event::Acknowledge {
            id: "a".into(),
            token: token(1),
            now: 2,
        })
        .unwrap();
        e.apply(Event::Acknowledge {
            id: "a".into(),
            token: token(999),
            now: 3,
        })
        .unwrap();
        assert_eq!(e.summary().delivered, 1);
        let bad =
            r#"{"kind":"acknowledge","id":"missing","token":{"generation":1,"owner":"x"},"now":0}"#;
        assert!(Engine::recover(bad).is_err());
    }
}
