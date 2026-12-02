use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RotationPlan {
    pub token_lifetime_seconds: u64,
    pub verifier_refresh_seconds: u64,
    pub clock_skew_seconds: u64,
    pub keys: Vec<KeySchedule>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeySchedule {
    pub id: String,
    pub activates_at: i64,
    pub retires_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    SigningVerificationGap,
    PrematureRetirement,
    StaleKeyTrust,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub kind: FindingKind,
    pub start: i64,
    pub end: i64,
    pub key_ids: Vec<String>,
    pub explanation: String,
    pub token_lifetime_seconds: u64,
    pub verifier_refresh_seconds: u64,
    pub clock_skew_seconds: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Analysis {
    pub findings: Vec<Finding>,
    pub safe: bool,
}

impl RotationPlan {
    pub fn validate(&self) -> Result<(), String> {
        if self.token_lifetime_seconds == 0 {
            return Err("token_lifetime_seconds must be positive".into());
        }
        if self.verifier_refresh_seconds == 0 {
            return Err("verifier_refresh_seconds must be positive".into());
        }
        if self.keys.len() < 2 {
            return Err("at least two keys are required to analyze a rotation".into());
        }
        let mut ids = BTreeSet::new();
        for key in &self.keys {
            if key.id.trim().is_empty() {
                return Err("key id must not be empty".into());
            }
            if !ids.insert(key.id.as_str()) {
                return Err(format!("duplicate key id {:?}", key.id));
            }
            if key.activates_at >= key.retires_at {
                return Err(format!("key {:?} must retire after activation", key.id));
            }
        }
        Ok(())
    }

    pub fn analyze(&self) -> Result<Analysis, String> {
        self.validate()?;
        let mut keys = self.keys.clone();
        keys.sort_by(|a, b| (a.activates_at, &a.id).cmp(&(b.activates_at, &b.id)));
        let lifetime = i64::try_from(self.token_lifetime_seconds)
            .map_err(|_| "token_lifetime_seconds exceeds supported timeline")?;
        let skew = i64::try_from(self.clock_skew_seconds)
            .map_err(|_| "clock_skew_seconds exceeds supported timeline")?;
        let refresh = i64::try_from(self.verifier_refresh_seconds)
            .map_err(|_| "verifier_refresh_seconds exceeds supported timeline")?;
        let mut findings = Vec::new();
        for pair in keys.windows(2) {
            let old = &pair[0];
            let new = &pair[1];
            let latest_valid = new
                .activates_at
                .checked_add(lifetime)
                .and_then(|t| t.checked_add(skew))
                .ok_or("timeline overflow")?;
            if old.retires_at < latest_valid {
                findings.push(self.finding(FindingKind::PrematureRetirement, old.retires_at, latest_valid,
                    vec![old.id.clone(), new.id.clone()], "tokens issued immediately before the next activation may outlive the retiring key"));
            }
            let earliest_safe_removal = old
                .retires_at
                .checked_add(lifetime)
                .and_then(|t| t.checked_add(skew))
                .ok_or("timeline overflow")?;
            let stale_end = old
                .retires_at
                .checked_add(refresh)
                .ok_or("timeline overflow")?;
            if earliest_safe_removal < stale_end {
                findings.push(self.finding(FindingKind::StaleKeyTrust, earliest_safe_removal, stale_end,
                    vec![old.id.clone()], "a verifier that has not refreshed may continue trusting this key after scheduled retirement"));
            }
        }
        // A signing gap occurs wherever no key is active, from a retirement to the next activation.
        for pair in keys.windows(2) {
            if pair[0].retires_at < pair[1].activates_at {
                findings.push(self.finding(
                    FindingKind::SigningVerificationGap,
                    pair[0].retires_at,
                    pair[1].activates_at,
                    vec![pair[0].id.clone(), pair[1].id.clone()],
                    "no scheduled key is active during this interval",
                ));
            }
        }
        findings.sort_by(|a, b| {
            (a.start, a.end, kind_order(&a.kind), &a.key_ids).cmp(&(
                b.start,
                b.end,
                kind_order(&b.kind),
                &b.key_ids,
            ))
        });
        findings.dedup();
        let safe = findings.is_empty();
        Ok(Analysis { findings, safe })
    }

    fn finding(
        &self,
        kind: FindingKind,
        start: i64,
        end: i64,
        key_ids: Vec<String>,
        explanation: &str,
    ) -> Finding {
        Finding {
            kind,
            start,
            end,
            key_ids,
            explanation: explanation.into(),
            token_lifetime_seconds: self.token_lifetime_seconds,
            verifier_refresh_seconds: self.verifier_refresh_seconds,
            clock_skew_seconds: self.clock_skew_seconds,
        }
    }
}

fn kind_order(kind: &FindingKind) -> u8 {
    match kind {
        FindingKind::SigningVerificationGap => 0,
        FindingKind::PrematureRetirement => 1,
        FindingKind::StaleKeyTrust => 2,
    }
}
