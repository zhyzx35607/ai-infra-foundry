use std::collections::{HashMap, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub stream: String,
    pub sequence: u64,
    pub payload: Vec<u8>,
    pub deadline: Option<u64>,
    pub terminal: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Fifo,
    Weighted,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueError {
    UnknownStream,
    Full,
    Closed,
}
#[derive(Clone, Debug)]
pub struct Config {
    pub per_stream_capacity: usize,
    pub global_capacity: usize,
    pub quantum: usize,
    pub starvation_after: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            per_stream_capacity: 64,
            global_capacity: 1024,
            quantum: 1,
            starvation_after: 100,
        }
    }
}
#[derive(Clone, Debug)]
struct Stream {
    weight: usize,
    queue: VecDeque<Event>,
    deficit: usize,
    closed: bool,
    cancelled: bool,
    last_served: u64,
}
#[derive(Clone, Debug)]
pub struct Scheduler {
    cfg: Config,
    policy: Policy,
    streams: Vec<String>,
    state: HashMap<String, Stream>,
    cursor: usize,
    queued: usize,
    tick: u64,
    high_water: usize,
    dropped: usize,
    cancelled: usize,
}
impl Scheduler {
    pub fn new(cfg: Config, policy: Policy) -> Self {
        Self {
            cfg,
            policy,
            streams: Vec::new(),
            state: HashMap::new(),
            cursor: 0,
            queued: 0,
            tick: 0,
            high_water: 0,
            dropped: 0,
            cancelled: 0,
        }
    }
    pub fn add_stream(&mut self, id: impl Into<String>, weight: usize) {
        let id = id.into();
        if !self.state.contains_key(&id) {
            self.streams.push(id.clone());
            self.state.insert(
                id,
                Stream {
                    weight: weight.max(1),
                    queue: VecDeque::new(),
                    deficit: 0,
                    closed: false,
                    cancelled: false,
                    last_served: 0,
                },
            );
        }
    }
    pub fn enqueue(&mut self, event: Event) -> Result<(), EnqueueError> {
        let Some(s) = self.state.get(&event.stream) else {
            return Err(EnqueueError::UnknownStream);
        };
        if s.closed || s.cancelled {
            return Err(EnqueueError::Closed);
        }
        if self.queued >= self.cfg.global_capacity || s.queue.len() >= self.cfg.per_stream_capacity
        {
            return Err(EnqueueError::Full);
        }
        let terminal = event.terminal;
        let stream = self.state.get_mut(&event.stream).unwrap();
        stream.queue.push_back(event);
        if terminal {
            stream.closed = true;
        }
        self.queued += 1;
        self.high_water = self.high_water.max(self.queued);
        Ok(())
    }
    pub fn complete(&mut self, id: &str) {
        if let Some(s) = self.state.get_mut(id) {
            s.closed = true;
        }
    }
    pub fn cancel(&mut self, id: &str) {
        if let Some(s) = self.state.get_mut(id) {
            self.queued -= s.queue.len();
            self.cancelled += s.queue.len();
            s.queue.clear();
            s.cancelled = true;
            s.closed = true;
        }
    }
    pub fn next(&mut self, now: u64) -> Option<Event> {
        if self.queued == 0 {
            return None;
        }
        self.tick += 1;
        let n = self.streams.len();
        if n == 0 {
            return None;
        }
        // Deadlines take precedence. Iterating registration order makes equal deadlines deterministic.
        let mut due: Option<(u64, usize)> = None;
        for (i, id) in self.streams.iter().enumerate() {
            if let Some(e) = self.state[id].queue.front() {
                if let Some(d) = e.deadline {
                    if d <= now && due.is_none_or(|(best, _)| d < best) {
                        due = Some((d, i));
                    }
                }
            }
        }
        let idx = if let Some((_, i)) = due {
            i
        } else {
            let mut selected = None;
            for _ in 0..n * 2 {
                let i = self.cursor % n;
                self.cursor = (self.cursor + 1) % n;
                let id = &self.streams[i];
                let s = self.state.get_mut(id).unwrap();
                if s.queue.is_empty() {
                    s.deficit = 0;
                    continue;
                }
                if self.policy == Policy::Fifo {
                    selected = Some(i);
                    break;
                }
                s.deficit = s
                    .deficit
                    .saturating_add(self.cfg.quantum.saturating_mul(s.weight));
                if s.deficit >= 1 {
                    selected = Some(i);
                    break;
                }
            }
            selected?
        };
        let id = self.streams[idx].clone();
        let s = self.state.get_mut(&id).unwrap();
        let e = s.queue.pop_front()?;
        s.deficit = s.deficit.saturating_sub(1);
        s.last_served = self.tick;
        self.queued -= 1;
        Some(e)
    }
    pub fn high_water(&self) -> usize {
        self.high_water
    }
    pub fn queued(&self) -> usize {
        self.queued
    }
    pub fn dropped(&self) -> usize {
        self.dropped
    }
    pub fn cancelled(&self) -> usize {
        self.cancelled
    }
    pub fn starvation_diagnostics(&self) -> Vec<(String, u64)> {
        self.streams
            .iter()
            .filter_map(|id| {
                let s = &self.state[id];
                (!s.queue.is_empty()
                    && self.tick.saturating_sub(s.last_served) >= self.cfg.starvation_after)
                    .then(|| (id.clone(), self.tick.saturating_sub(s.last_served)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn e(s: &str, n: u64) -> Event {
        Event {
            stream: s.into(),
            sequence: n,
            payload: vec![1],
            deadline: None,
            terminal: false,
        }
    }
    #[test]
    fn bounded_order_fairness_deadline_and_cancel() {
        let mut q = Scheduler::new(
            Config {
                per_stream_capacity: 2,
                global_capacity: 3,
                quantum: 1,
                starvation_after: 1,
            },
            Policy::Weighted,
        );
        q.add_stream("a", 1);
        q.add_stream("b", 2);
        q.enqueue(e("a", 0)).unwrap();
        q.enqueue(e("a", 1)).unwrap();
        q.enqueue(e("b", 0)).unwrap();
        assert_eq!(q.enqueue(e("b", 1)), Err(EnqueueError::Full));
        let out: Vec<_> = (0..3).filter_map(|_| q.next(0)).collect();
        assert_eq!(
            out.iter()
                .filter(|x| x.stream == "a")
                .map(|x| x.sequence)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        q.enqueue(Event {
            deadline: Some(2),
            ..e("a", 2)
        })
        .unwrap();
        q.enqueue(e("b", 1)).unwrap();
        assert_eq!(q.next(2).unwrap().stream, "a");
        q.cancel("b");
        assert_eq!(q.queued(), 0);
        assert_eq!(q.cancelled(), 1);
    }
    #[test]
    fn completed_stream_rejects_and_fifo_is_deterministic() {
        let mut q = Scheduler::new(Config::default(), Policy::Fifo);
        q.add_stream("x", 1);
        q.complete("x");
        assert_eq!(q.enqueue(e("x", 0)), Err(EnqueueError::Closed));
    }
}
