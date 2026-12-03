use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
#[serde(transparent)]
pub struct DnsName(String);

impl DnsName {
    /// Parses an ASCII DNS presentation name, removes a final root dot, and
    /// canonicalizes the result to lowercase. The root name is represented as `.`.
    pub fn new(value: impl AsRef<str>) -> Result<Self, CacheError> {
        let value = value.as_ref();
        if value == "." {
            return Ok(Self(".".into()));
        }
        let name = value.strip_suffix('.').unwrap_or(value);
        if name.is_empty() || name.len() > 253 || !name.is_ascii() {
            return Err(CacheError::new(
                "DNS name must contain 1 to 253 ASCII octets",
            ));
        }
        for label in name.split('.') {
            if label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            {
                return Err(CacheError::new(format!("invalid DNS label {label:?}")));
            }
        }
        Ok(Self(name.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for DnsName {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(de::Error::custom)
    }
}

fn valid_numeric_dns_code(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|digits| {
        !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && digits.parse::<u16>().is_ok()
    })
}

fn valid_record_type(value: &str) -> bool {
    (!value.is_empty() && value != "TYPE" && value.bytes().all(|byte| byte.is_ascii_alphabetic()))
        || matches!(value, "A6" | "NSAP-PTR")
        || valid_numeric_dns_code(value, "TYPE")
}

fn valid_dns_class(value: &str) -> bool {
    matches!(value, "IN" | "CH" | "HS" | "CS" | "NONE" | "ANY")
        || valid_numeric_dns_code(value, "CLASS")
}

macro_rules! dns_token_type {
    ($name:ident, $description:literal, $validator:path) => {
        #[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl AsRef<str>) -> Result<Self, CacheError> {
                let value = value.as_ref();
                let canonical = value.to_ascii_uppercase();
                if canonical.len() > 16 || !$validator(&canonical) {
                    return Err(CacheError::new(concat!(
                        "invalid DNS ",
                        $description,
                        " token"
                    )));
                }
                Ok(Self(canonical))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                Self::new(value).map_err(de::Error::custom)
            }
        }
    };
}

dns_token_type!(RecordType, "record type", valid_record_type);
dns_token_type!(DnsClass, "class", valid_dns_class);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnsKey {
    name: DnsName,
    rr_type: RecordType,
    class: DnsClass,
}

impl DnsKey {
    pub fn new(
        name: impl AsRef<str>,
        rr_type: impl AsRef<str>,
        class: impl AsRef<str>,
    ) -> Result<Self, CacheError> {
        Ok(Self {
            name: DnsName::new(name)?,
            rr_type: RecordType::new(rr_type)?,
            class: DnsClass::new(class)?,
        })
    }

    pub fn name(&self) -> &DnsName {
        &self.name
    }

    pub fn rr_type(&self) -> &RecordType {
        &self.rr_type
    }

    pub fn class(&self) -> &DnsClass {
        &self.class
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordSetKind {
    Positive,
    Negative,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RecordSetData {
    Positive {
        records: Vec<String>,
        ttl: u64,
    },
    Negative {
        rcode: String,
        soa_ttl: u64,
        soa_minimum: u64,
    },
}

/// A validated cacheable positive answer or RFC 2308 negative answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordSet {
    data: RecordSetData,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum RecordSetWire {
    Positive {
        records: Vec<String>,
        ttl: u64,
    },
    Negative {
        rcode: String,
        soa_ttl: u64,
        soa_minimum: u64,
    },
}

impl RecordSet {
    pub fn positive(records: Vec<String>, ttl: u64) -> Result<Self, CacheError> {
        if ttl == 0
            || records.is_empty()
            || records
                .iter()
                .any(|record| record.trim().is_empty() || record.chars().any(char::is_control))
        {
            return Err(CacheError::new(
                "positive record sets require non-empty records and a positive TTL",
            ));
        }
        Ok(Self {
            data: RecordSetData::Positive { records, ttl },
        })
    }

    /// Builds a cacheable NXDOMAIN or NODATA response. RFC 2308 derives its
    /// lifetime from `min(SOA TTL, SOA.MINIMUM)`; zero-derived lifetimes cannot
    /// be stored in a response cache and are rejected.
    pub fn negative(
        rcode: impl AsRef<str>,
        soa_ttl: u64,
        soa_minimum: u64,
    ) -> Result<Self, CacheError> {
        let rcode = rcode.as_ref().to_ascii_uppercase();
        if !matches!(rcode.as_str(), "NXDOMAIN" | "NOERROR") || soa_ttl.min(soa_minimum) == 0 {
            return Err(CacheError::new(
                "negative responses require NXDOMAIN or NOERROR and a positive derived TTL",
            ));
        }
        Ok(Self {
            data: RecordSetData::Negative {
                rcode,
                soa_ttl,
                soa_minimum,
            },
        })
    }

    pub fn kind(&self) -> RecordSetKind {
        match self.data {
            RecordSetData::Positive { .. } => RecordSetKind::Positive,
            RecordSetData::Negative { .. } => RecordSetKind::Negative,
        }
    }

    pub fn records(&self) -> Option<&[String]> {
        match &self.data {
            RecordSetData::Positive { records, .. } => Some(records),
            RecordSetData::Negative { .. } => None,
        }
    }

    pub fn rcode(&self) -> Option<&str> {
        match &self.data {
            RecordSetData::Positive { .. } => None,
            RecordSetData::Negative { rcode, .. } => Some(rcode),
        }
    }

    pub fn ttl(&self) -> Option<u64> {
        match self.data {
            RecordSetData::Positive { ttl, .. } => Some(ttl),
            RecordSetData::Negative { .. } => None,
        }
    }

    fn lifetime(&self, max_ttl: u64, max_negative_ttl: u64) -> u64 {
        match self.data {
            RecordSetData::Positive { ttl, .. } => ttl.min(max_ttl),
            RecordSetData::Negative {
                soa_ttl,
                soa_minimum,
                ..
            } => soa_ttl.min(soa_minimum).min(max_negative_ttl),
        }
    }
}

impl Serialize for RecordSet {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let wire = match &self.data {
            RecordSetData::Positive { records, ttl } => RecordSetWire::Positive {
                records: records.clone(),
                ttl: *ttl,
            },
            RecordSetData::Negative {
                rcode,
                soa_ttl,
                soa_minimum,
            } => RecordSetWire::Negative {
                rcode: rcode.clone(),
                soa_ttl: *soa_ttl,
                soa_minimum: *soa_minimum,
            },
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RecordSet {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match RecordSetWire::deserialize(deserializer)? {
            RecordSetWire::Positive { records, ttl } => {
                Self::positive(records, ttl).map_err(de::Error::custom)
            }
            RecordSetWire::Negative {
                rcode,
                soa_ttl,
                soa_minimum,
            } => Self::negative(rcode, soa_ttl, soa_minimum).map_err(de::Error::custom),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheError(String);

impl CacheError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for CacheError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CacheError {}

/// `now` must be monotonic and expressed in seconds.
pub trait Clock {
    fn now(&self) -> u64;
}

#[derive(Clone, Debug)]
pub struct ManualClock {
    now: u64,
}

impl ManualClock {
    pub fn new(now: u64) -> Self {
        Self { now }
    }

    pub fn advance(&mut self, delta: u64) {
        self.now = self.now.saturating_add(delta);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> u64 {
        self.now
    }
}

pub trait AdvanceClock {
    fn advance(&mut self, delta: u64);
}

impl AdvanceClock for ManualClock {
    fn advance(&mut self, delta: u64) {
        ManualClock::advance(self, delta);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub capacity: usize,
    pub max_ttl: u64,
    pub max_negative_ttl: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            capacity: 1024,
            max_ttl: 86_400,
            max_negative_ttl: 3_600,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Hit,
    Miss,
    Admitted,
    Replaced,
    Rejected,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct Counters {
    pub hits: u64,
    pub misses: u64,
    pub expirations: u64,
    pub admissions: u64,
    pub replacements: u64,
    pub rejections: u64,
    pub evictions: u64,
}

#[derive(Clone)]
struct Entry {
    value: RecordSet,
    expires_at: u64,
    last_used_sequence: u128,
}

pub struct DnsCache<C: Clock> {
    clock: C,
    config: Config,
    entries: BTreeMap<DnsKey, Entry>,
    counters: Counters,
    next_use_sequence: u128,
}

impl<C: Clock> DnsCache<C> {
    pub fn new(clock: C, config: Config) -> Result<Self, CacheError> {
        if config.max_ttl == 0 || config.max_negative_ttl == 0 {
            return Err(CacheError::new("TTL caps must be positive"));
        }
        Ok(Self {
            clock,
            config,
            entries: BTreeMap::new(),
            counters: Counters::default(),
            next_use_sequence: 0,
        })
    }

    pub fn lookup(&mut self, key: &DnsKey) -> Option<&RecordSet> {
        self.expire_due();
        if !self.entries.contains_key(key) {
            self.counters.misses = self.counters.misses.saturating_add(1);
            return None;
        }
        let sequence = self.take_use_sequence();
        let entry = self.entries.get_mut(key)?;
        entry.last_used_sequence = sequence;
        self.counters.hits = self.counters.hits.saturating_add(1);
        Some(&entry.value)
    }

    pub fn insert(&mut self, key: DnsKey, value: RecordSet) -> Outcome {
        self.expire_due();
        let lifetime = value.lifetime(self.config.max_ttl, self.config.max_negative_ttl);
        if lifetime == 0 || self.config.capacity == 0 {
            self.counters.rejections = self.counters.rejections.saturating_add(1);
            return Outcome::Rejected;
        }

        let now = self.clock.now();
        let Some(expires_at) = now.checked_add(lifetime) else {
            self.counters.rejections = self.counters.rejections.saturating_add(1);
            return Outcome::Rejected;
        };
        if self.entries.contains_key(&key) {
            let sequence = self.take_use_sequence();
            self.entries.insert(
                key,
                Entry {
                    value,
                    expires_at,
                    last_used_sequence: sequence,
                },
            );
            self.counters.replacements = self.counters.replacements.saturating_add(1);
            return Outcome::Replaced;
        }

        if self.entries.len() >= self.config.capacity {
            let victim = self
                .entries
                .iter()
                .min_by(|(left_key, left), (right_key, right)| {
                    left.last_used_sequence
                        .cmp(&right.last_used_sequence)
                        .then_with(|| left_key.cmp(right_key))
                })
                .map(|(key, _)| key.clone());
            if let Some(victim) = victim {
                self.entries.remove(&victim);
                self.counters.evictions = self.counters.evictions.saturating_add(1);
            }
        }

        let sequence = self.take_use_sequence();
        self.entries.insert(
            key,
            Entry {
                value,
                expires_at,
                last_used_sequence: sequence,
            },
        );
        self.counters.admissions = self.counters.admissions.saturating_add(1);
        Outcome::Admitted
    }

    /// Returns live occupancy, removing any entries whose exact expiry
    /// boundary has been reached and accounting for each expiration once.
    pub fn occupancy(&mut self) -> usize {
        self.expire_due();
        self.entries.len()
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    pub fn now(&self) -> u64 {
        self.clock.now()
    }

    pub fn advance(&mut self, delta: u64)
    where
        C: AdvanceClock,
    {
        self.clock.advance(delta);
        self.expire_due();
    }

    fn take_use_sequence(&mut self) -> u128 {
        let sequence = self.next_use_sequence;
        self.next_use_sequence = self.next_use_sequence.saturating_add(1);
        sequence
    }

    fn expire_due(&mut self) {
        let now = self.clock.now();
        let expired: Vec<DnsKey> = self
            .entries
            .iter()
            .filter(|(_, entry)| now >= entry.expires_at)
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.entries.remove(&key);
            self.counters.expirations = self.counters.expirations.saturating_add(1);
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum WorkloadEvent {
    Advance { by: u64 },
    Lookup { key: DnsKey },
    Insert { key: DnsKey, value: RecordSet },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReplayReport {
    pub now: u64,
    pub occupancy: usize,
    pub counters: Counters,
    pub outcomes: Vec<Outcome>,
}

/// Replays one JSON event per non-empty line. Time advances only through
/// explicit `advance` events, making results independent of wall-clock time.
pub fn replay(input: &str, config: Config) -> Result<ReplayReport, CacheError> {
    let clock = ManualClock::new(0);
    let mut cache = DnsCache::new(clock, config)?;
    let mut outcomes = Vec::new();
    for (line_index, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let event: WorkloadEvent = serde_json::from_str(line)
            .map_err(|error| CacheError::new(format!("line {}: {error}", line_index + 1)))?;
        match event {
            WorkloadEvent::Advance { by } => cache.advance(by),
            WorkloadEvent::Lookup { key } => outcomes.push(if cache.lookup(&key).is_some() {
                Outcome::Hit
            } else {
                Outcome::Miss
            }),
            WorkloadEvent::Insert { key, value } => outcomes.push(cache.insert(key, value)),
        }
    }
    let occupancy = cache.occupancy();
    Ok(ReplayReport {
        now: cache.now(),
        occupancy,
        counters: cache.counters().clone(),
        outcomes,
    })
}

pub fn replay_jsonl(input: &str, config: Config) -> Result<String, CacheError> {
    serde_json::to_string(&replay(input, config)?)
        .map_err(|error| CacheError::new(error.to_string()))
}
