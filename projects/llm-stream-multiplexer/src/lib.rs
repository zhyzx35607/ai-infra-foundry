use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Token {
        request_id: String,
        sequence: u64,
        text: String,
    },
    Complete {
        request_id: String,
        sequence: u64,
    },
    Cancel {
        request_id: String,
        sequence: u64,
    },
    Fail {
        request_id: String,
        sequence: u64,
        message: String,
    },
}

impl Event {
    fn request_id(&self) -> &str {
        match self {
            Self::Token { request_id, .. }
            | Self::Complete { request_id, .. }
            | Self::Cancel { request_id, .. }
            | Self::Fail { request_id, .. } => request_id,
        }
    }
    fn sequence(&self) -> u64 {
        match self {
            Self::Token { sequence, .. }
            | Self::Complete { sequence, .. }
            | Self::Cancel { sequence, .. }
            | Self::Fail { sequence, .. } => *sequence,
        }
    }
    fn is_terminal(&self) -> bool {
        !matches!(self, Self::Token { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backpressure {
    Reject,
    FailRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outcome {
    Delivered { event: Event },
    Rejected { request_id: String, reason: String },
}

#[derive(Debug, PartialEq, Eq)]
pub enum MuxError {
    DuplicateRequest(String),
    UnknownRequest(String),
    Terminal(String),
    Sequence {
        request_id: String,
        expected: u64,
        actual: u64,
    },
    Full(String),
    ZeroCapacity,
}

impl fmt::Display for MuxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateRequest(id) => write!(f, "request {id} already exists"),
            Self::UnknownRequest(id) => write!(f, "unknown request {id}"),
            Self::Terminal(id) => write!(f, "request {id} is terminal"),
            Self::Sequence {
                request_id,
                expected,
                actual,
            } => write!(
                f,
                "sequence for {request_id} must be {expected}, got {actual}"
            ),
            Self::Full(id) => write!(f, "queue for {id} is full"),
            Self::ZeroCapacity => f.write_str("queue capacity must be positive"),
        }
    }
}

impl std::error::Error for MuxError {}

struct Stream {
    queue: VecDeque<Event>,
    next_sequence: u64,
    terminal: bool,
}

/// Single-owner scheduler. Producers submit events and a consumer drains fairly.
pub struct Multiplexer {
    capacity: usize,
    backpressure: Backpressure,
    streams: HashMap<String, Stream>,
    order: VecDeque<String>,
    cursor: usize,
}

impl Multiplexer {
    pub fn new(capacity: usize, backpressure: Backpressure) -> Result<Self, MuxError> {
        if capacity == 0 {
            return Err(MuxError::ZeroCapacity);
        }
        Ok(Self {
            capacity,
            backpressure,
            streams: HashMap::new(),
            order: VecDeque::new(),
            cursor: 0,
        })
    }

    pub fn open(&mut self, request_id: impl Into<String>) -> Result<(), MuxError> {
        let id = request_id.into();
        if self.streams.contains_key(&id) {
            return Err(MuxError::DuplicateRequest(id));
        }
        self.order.push_back(id.clone());
        self.streams.insert(
            id,
            Stream {
                queue: VecDeque::new(),
                next_sequence: 0,
                terminal: false,
            },
        );
        Ok(())
    }

    pub fn submit(&mut self, event: Event) -> Result<(), MuxError> {
        let id = event.request_id().to_owned();
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or_else(|| MuxError::UnknownRequest(id.clone()))?;
        if stream.terminal {
            return Err(MuxError::Terminal(id));
        }
        let actual = event.sequence();
        if actual != stream.next_sequence {
            return Err(MuxError::Sequence {
                request_id: id,
                expected: stream.next_sequence,
                actual,
            });
        }
        if stream.queue.len() >= self.capacity {
            if self.backpressure == Backpressure::Reject {
                return Err(MuxError::Full(id));
            }
            let failure_sequence = stream
                .queue
                .pop_back()
                .map(|queued| queued.sequence())
                .unwrap_or(actual);
            stream.queue.push_back(Event::Fail {
                request_id: id,
                sequence: failure_sequence,
                message: "backpressure queue capacity exceeded".into(),
            });
            stream.terminal = true;
            return Ok(());
        }
        stream.terminal = event.is_terminal();
        stream.next_sequence += 1;
        stream.queue.push_back(event);
        Ok(())
    }

    /// Enqueue cancellation at the next valid sequence. Pending items remain ordered.
    pub fn cancel(&mut self, request_id: &str) -> Result<(), MuxError> {
        let stream = self
            .streams
            .get_mut(request_id)
            .ok_or_else(|| MuxError::UnknownRequest(request_id.to_owned()))?;
        if stream.terminal {
            return Err(MuxError::Terminal(request_id.to_owned()));
        }
        let event = Event::Cancel {
            request_id: request_id.to_owned(),
            sequence: stream.next_sequence,
        };
        stream.next_sequence += 1;
        stream.terminal = true;
        if stream.queue.len() >= self.capacity {
            stream.queue.pop_back();
        }
        stream.queue.push_back(event);
        Ok(())
    }

    /// Fail one active request while preserving all other streams.
    pub fn fail(&mut self, request_id: &str, message: impl Into<String>) -> Result<(), MuxError> {
        let stream = self
            .streams
            .get_mut(request_id)
            .ok_or_else(|| MuxError::UnknownRequest(request_id.to_owned()))?;
        if stream.terminal {
            return Err(MuxError::Terminal(request_id.to_owned()));
        }
        let event = Event::Fail {
            request_id: request_id.to_owned(),
            sequence: stream.next_sequence,
            message: message.into(),
        };
        stream.next_sequence += 1;
        stream.terminal = true;
        if stream.queue.len() >= self.capacity {
            stream.queue.pop_back();
        }
        stream.queue.push_back(event);
        Ok(())
    }

    /// Return at most one event per call, rotating through active requests.
    pub fn pop_fair(&mut self) -> Option<Event> {
        if self.order.is_empty() {
            return None;
        }
        let count = self.order.len();
        for _ in 0..count {
            self.cursor %= self.order.len();
            let id = self.order[self.cursor].clone();
            self.cursor = (self.cursor + 1) % self.order.len();
            if let Some(event) = self
                .streams
                .get_mut(&id)
                .and_then(|stream| stream.queue.pop_front())
            {
                return Some(event);
            }
        }
        None
    }

    pub fn queue_len(&self, request_id: &str) -> Option<usize> {
        self.streams.get(request_id).map(|s| s.queue.len())
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }
    pub fn is_terminal(&self, request_id: &str) -> Option<bool> {
        self.streams.get(request_id).map(|s| s.terminal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fair_ordering_capacity_and_overflow_isolation() {
        let mut mux = Multiplexer::new(2, Backpressure::FailRequest).unwrap();
        mux.open("a").unwrap();
        mux.open("b").unwrap();
        for (id, seq) in [("a", 0), ("a", 1), ("a", 2), ("b", 0)] {
            mux.submit(Event::Token {
                request_id: id.into(),
                sequence: seq,
                text: seq.to_string(),
            })
            .unwrap();
        }
        assert_eq!(mux.queue_len("a"), Some(2));
        assert_eq!(mux.queue_len("b"), Some(1));
        assert!(matches!(
            mux.pop_fair(),
            Some(Event::Token { request_id, sequence: 0, .. }) if request_id == "a"
        ));
        assert!(
            matches!(mux.pop_fair(), Some(Event::Token { request_id, sequence: 0, .. }) if request_id == "b")
        );
        assert!(matches!(
            mux.pop_fair(),
            Some(Event::Fail { request_id, sequence: 1, .. }) if request_id == "a"
        ));
    }

    #[test]
    fn reject_cancel_and_failure_are_isolated_and_terminal_once() {
        let mut mux = Multiplexer::new(1, Backpressure::Reject).unwrap();
        mux.open("slow").unwrap();
        mux.open("other").unwrap();
        mux.submit(Event::Token {
            request_id: "slow".into(),
            sequence: 0,
            text: "x".into(),
        })
        .unwrap();
        assert_eq!(
            mux.submit(Event::Token {
                request_id: "slow".into(),
                sequence: 1,
                text: "y".into()
            }),
            Err(MuxError::Full("slow".into()))
        );
        mux.cancel("slow").unwrap();
        assert_eq!(
            mux.submit(Event::Complete {
                request_id: "slow".into(),
                sequence: 2
            }),
            Err(MuxError::Terminal("slow".into()))
        );
        mux.fail("other", "provider failed").unwrap();
        assert!(
            matches!(mux.pop_fair(), Some(Event::Cancel { request_id, sequence: 1 }) if request_id == "slow")
        );
        assert!(
            matches!(mux.pop_fair(), Some(Event::Fail { request_id, sequence: 0, .. }) if request_id == "other")
        );
    }

    #[test]
    fn validates_sequence_and_terminal() {
        let mut mux = Multiplexer::new(2, Backpressure::Reject).unwrap();
        mux.open("r").unwrap();
        assert!(matches!(
            mux.submit(Event::Complete {
                request_id: "r".into(),
                sequence: 1
            }),
            Err(MuxError::Sequence { .. })
        ));
        mux.submit(Event::Complete {
            request_id: "r".into(),
            sequence: 0,
        })
        .unwrap();
        assert_eq!(
            mux.submit(Event::Complete {
                request_id: "r".into(),
                sequence: 1
            }),
            Err(MuxError::Terminal("r".into()))
        );
    }
}
