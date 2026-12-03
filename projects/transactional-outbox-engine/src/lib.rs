use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
pub struct LeaseToken {
    pub generation: u64,
    pub owner: String,
}

impl LeaseToken {
    fn validate(&self) -> Result<(), Error> {
        if self.generation == 0 || self.owner.trim().is_empty() {
            return Err(Error::Invalid(
                "lease token requires a positive generation and owner".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeliveryState {
    Pending {
        attempts: u32,
        available_at: u64,
    },
    Leased {
        attempts: u32,
        available_at: u64,
        token: LeaseToken,
        leased_at: u64,
        expires_at: u64,
    },
    Delivered {
        attempts: u32,
        delivered_at: u64,
        token: LeaseToken,
    },
    DeadLettered {
        attempts: u32,
        at: u64,
        reason: String,
    },
}

/// A deterministic event log. Claim generations are assigned from log order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Enqueue {
        record: OutboxRecord,
    },
    Claim {
        id: String,
        owner: String,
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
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
            Self::Invalid(message) | Self::Missing(message) | Self::Rejected(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for Error {}

impl Engine {
    /// Applies one event without changing engine state when it is rejected.
    pub fn apply(&mut self, event: Event) -> Result<(), Error> {
        match event {
            Event::Enqueue { record } => {
                record.validate()?;
                if self.entries.contains_key(&record.id) {
                    return Err(Error::Rejected(format!("duplicate event id {}", record.id)));
                }
                let id = record.id.clone();
                let available_at = record.created_at;
                self.entries.insert(
                    id,
                    Entry {
                        record,
                        state: DeliveryState::Pending {
                            attempts: 0,
                            available_at,
                        },
                    },
                );
            }
            Event::Claim {
                id,
                owner,
                now,
                lease_until,
            } => {
                if owner.trim().is_empty() || lease_until <= now {
                    return Err(Error::Invalid(
                        "claim requires an owner and future lease expiry".into(),
                    ));
                }
                let entry = self
                    .entries
                    .get(&id)
                    .ok_or_else(|| Error::Missing(format!("unknown event {id}")))?;
                let attempts = match entry.state {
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
                if attempts >= entry.record.max_attempts {
                    self.entry_mut(&id)?.state = DeliveryState::DeadLettered {
                        attempts,
                        at: now,
                        reason: "attempt limit reached".into(),
                    };
                    return Ok(());
                }
                let generation = self
                    .next_generation
                    .checked_add(1)
                    .ok_or_else(|| Error::Invalid("lease generation overflow".into()))?;
                let available_at = match entry.state {
                    DeliveryState::Pending { available_at, .. }
                    | DeliveryState::Leased { available_at, .. } => available_at,
                    _ => unreachable!("claimable states were checked above"),
                };
                let entry = self.entry_mut(&id)?;
                entry.state = DeliveryState::Leased {
                    attempts: attempts + 1,
                    available_at,
                    token: LeaseToken { generation, owner },
                    leased_at: now,
                    expires_at: lease_until,
                };
                self.next_generation = generation;
            }
            Event::Renew {
                id,
                token,
                now,
                lease_until,
            } => {
                token.validate()?;
                let entry = self.entry_mut(&id)?;
                match &mut entry.state {
                    DeliveryState::Leased {
                        token: active,
                        leased_at,
                        expires_at,
                        ..
                    } if *active == token
                        && now >= *leased_at
                        && now < *expires_at
                        && lease_until > *expires_at =>
                    {
                        *expires_at = lease_until;
                    }
                    _ => return Err(Error::Rejected(format!("stale or expired lease for {id}"))),
                }
            }
            Event::Acknowledge { id, token, now } => {
                token.validate()?;
                let entry = self.entry_mut(&id)?;
                match &entry.state {
                    DeliveryState::Delivered {
                        delivered_at,
                        token: acknowledged_token,
                        ..
                    } if *acknowledged_token == token && now >= *delivered_at => return Ok(()),
                    DeliveryState::Leased {
                        token: active,
                        attempts,
                        leased_at,
                        expires_at,
                        ..
                    } if *active == token && now >= *leased_at && now < *expires_at => {
                        entry.state = DeliveryState::Delivered {
                            attempts: *attempts,
                            delivered_at: now,
                            token,
                        };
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
                token.validate()?;
                let entry = self.entry_mut(&id)?;
                let attempts = match &entry.state {
                    DeliveryState::Leased {
                        token: active,
                        attempts,
                        leased_at,
                        expires_at,
                        ..
                    } if *active == token && now >= *leased_at && now < *expires_at => *attempts,
                    _ => return Err(Error::Rejected(format!("stale or expired retry for {id}"))),
                };
                if available_at < now {
                    return Err(Error::Invalid(
                        "retry availability precedes retry time".into(),
                    ));
                }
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
                token.validate()?;
                if reason.trim().is_empty() {
                    return Err(Error::Invalid(
                        "dead-letter reason must not be empty".into(),
                    ));
                }
                let entry = self.entry_mut(&id)?;
                let attempts = match &entry.state {
                    DeliveryState::Leased {
                        token: active,
                        attempts,
                        leased_at,
                        expires_at,
                        ..
                    } if *active == token && now >= *leased_at && now < *expires_at => *attempts,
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

    /// Replays JSONL atomically. A bad line leaves this engine unchanged.
    pub fn apply_jsonl(&mut self, input: &str) -> Result<(), Error> {
        let mut staged = self.clone();
        for (line_no, line) in input.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let event: Event = serde_json::from_str(line)
                .map_err(|error| Error::Invalid(format!("line {}: {error}", line_no + 1)))?;
            staged.apply(event).map_err(|error| match error {
                Error::Invalid(message) => {
                    Error::Invalid(format!("line {}: {message}", line_no + 1))
                }
                Error::Missing(message) => {
                    Error::Missing(format!("line {}: {message}", line_no + 1))
                }
                Error::Rejected(message) => {
                    Error::Rejected(format!("line {}: {message}", line_no + 1))
                }
            })?;
        }
        *self = staged;
        Ok(())
    }

    pub fn recover(input: &str) -> Result<Self, Error> {
        let mut engine = Self::default();
        engine.apply_jsonl(input)?;
        Ok(engine)
    }

    pub fn summary(&self) -> Summary {
        let mut summary = Summary::default();
        for entry in self.entries.values() {
            let attempts = match entry.state {
                DeliveryState::Pending { attempts, .. }
                | DeliveryState::Leased { attempts, .. }
                | DeliveryState::Delivered { attempts, .. }
                | DeliveryState::DeadLettered { attempts, .. } => attempts,
            };
            if attempts > 1 {
                summary.retried += 1;
            }
            match entry.state {
                DeliveryState::Pending { .. } | DeliveryState::Leased { .. } => {
                    summary.pending += 1;
                }
                DeliveryState::Delivered { .. } => summary.delivered += 1,
                DeliveryState::DeadLettered { .. } => summary.dead_lettered += 1,
            }
        }
        summary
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

    fn record(id: &str, max_attempts: u32) -> OutboxRecord {
        OutboxRecord {
            id: id.into(),
            payload: serde_json::json!({"v": 1}),
            created_at: 1,
            max_attempts,
        }
    }

    fn token(generation: u64) -> LeaseToken {
        LeaseToken {
            generation,
            owner: "worker".into(),
        }
    }

    fn enqueue(engine: &mut Engine, id: &str, max_attempts: u32) {
        engine
            .apply(Event::Enqueue {
                record: record(id, max_attempts),
            })
            .unwrap();
    }

    fn claim(engine: &mut Engine, id: &str, now: u64, lease_until: u64) {
        engine
            .apply(Event::Claim {
                id: id.into(),
                owner: "worker".into(),
                now,
                lease_until,
            })
            .unwrap();
    }

    #[test]
    fn expiry_reclaims_with_a_new_fence_and_attempts_are_monotonic() {
        let mut engine = Engine::default();
        enqueue(&mut engine, "a", 2);
        claim(&mut engine, "a", 1, 5);
        assert!(engine
            .apply(Event::Acknowledge {
                id: "a".into(),
                token: token(1),
                now: 5,
            })
            .is_err());
        claim(&mut engine, "a", 5, 9);
        assert_eq!(
            engine.entry("a").unwrap().state,
            DeliveryState::Leased {
                attempts: 2,
                available_at: 1,
                token: token(2),
                leased_at: 5,
                expires_at: 9,
            }
        );
        assert!(engine
            .apply(Event::Acknowledge {
                id: "a".into(),
                token: token(1),
                now: 6,
            })
            .is_err());
        engine
            .apply(Event::Retry {
                id: "a".into(),
                token: token(2),
                now: 6,
                available_at: 10,
            })
            .unwrap();
        assert!(matches!(
            engine.entry("a").unwrap().state,
            DeliveryState::DeadLettered { attempts: 2, .. }
        ));
    }

    #[test]
    fn duplicate_ack_requires_the_original_fence_and_is_idempotent() {
        let mut engine = Engine::default();
        enqueue(&mut engine, "a", 2);
        claim(&mut engine, "a", 1, 4);
        engine
            .apply(Event::Acknowledge {
                id: "a".into(),
                token: token(1),
                now: 2,
            })
            .unwrap();
        let delivered = engine.entry("a").unwrap().state.clone();
        engine
            .apply(Event::Acknowledge {
                id: "a".into(),
                token: token(1),
                now: 3,
            })
            .unwrap();
        assert_eq!(engine.entry("a").unwrap().state, delivered);
        assert!(engine
            .apply(Event::Acknowledge {
                id: "a".into(),
                token: token(999),
                now: 3,
            })
            .is_err());
    }

    #[test]
    fn retries_wait_until_available_and_recovery_rejects_invalid_sequences() {
        let trace = concat!(
            r#"{"kind":"enqueue","record":{"id":"a","payload":{"v":1},"created_at":2,"max_attempts":3}}"#,
            "\n",
            r#"{"kind":"claim","id":"a","owner":"worker","now":2,"lease_until":4}"#,
            "\n",
            r#"{"kind":"retry","id":"a","token":{"generation":1,"owner":"worker"},"now":3,"available_at":7}"#,
            "\n",
            r#"{"kind":"claim","id":"a","owner":"worker","now":7,"lease_until":10}"#,
            "\n",
            r#"{"kind":"acknowledge","id":"a","token":{"generation":2,"owner":"worker"},"now":8}"#,
            "\n",
            r#"{"kind":"acknowledge","id":"a","token":{"generation":2,"owner":"worker"},"now":9}"#,
        );
        let engine = Engine::recover(trace).unwrap();
        assert_eq!(engine.summary().delivered, 1);
        assert_eq!(engine.summary().retried, 1);

        let invalid = concat!(
            r#"{"kind":"enqueue","record":{"id":"b","payload":null,"created_at":0,"max_attempts":2}}"#,
            "\n",
            r#"{"kind":"acknowledge","id":"b","token":{"generation":1,"owner":"worker"},"now":0}"#,
        );
        assert!(Engine::recover(invalid).is_err());
    }

    #[test]
    fn replay_failure_does_not_partially_change_an_existing_engine() {
        let mut engine = Engine::default();
        let invalid = concat!(
            r#"{"kind":"enqueue","record":{"id":"b","payload":null,"created_at":0,"max_attempts":1}}"#,
            "\n",
            r#"{"kind":"claim","id":"missing","owner":"worker","now":0,"lease_until":1}"#,
        );
        assert!(engine.apply_jsonl(invalid).is_err());
        assert_eq!(engine.summary(), Summary::default());
    }

    #[test]
    fn event_time_cannot_precede_creation_or_lease_and_renewal_only_extends() {
        let mut engine = Engine::default();
        enqueue(&mut engine, "scheduled", 2);
        assert!(engine
            .apply(Event::Claim {
                id: "scheduled".into(),
                owner: "worker".into(),
                now: 0,
                lease_until: 1,
            })
            .is_err());
        claim(&mut engine, "scheduled", 1, 5);
        assert!(engine
            .apply(Event::Renew {
                id: "scheduled".into(),
                token: token(1),
                now: 0,
                lease_until: 6,
            })
            .is_err());
        assert!(engine
            .apply(Event::Renew {
                id: "scheduled".into(),
                token: token(1),
                now: 2,
                lease_until: 5,
            })
            .is_err());
        engine
            .apply(Event::Renew {
                id: "scheduled".into(),
                token: token(1),
                now: 2,
                lease_until: 8,
            })
            .unwrap();
    }
}
