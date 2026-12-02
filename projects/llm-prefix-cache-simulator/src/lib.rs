use std::collections::HashMap;
use std::io::{BufRead, Read};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub timestamp: u64,
    pub tokens: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy { Lru, Frequency, SizeAware }

impl Policy {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value { "lru" => Ok(Self::Lru), "frequency" => Ok(Self::Frequency), "size-aware" => Ok(Self::SizeAware), _ => Err(format!("unknown policy {value:?}")) }
    }
    pub fn name(self) -> &'static str { match self { Self::Lru => "lru", Self::Frequency => "frequency", Self::SizeAware => "size-aware" } }
}

#[derive(Clone, Debug)]
pub struct Config { pub capacity_bytes: usize, pub bytes_per_token: usize, pub min_admit_tokens: usize }

impl Default for Config { fn default() -> Self { Self { capacity_bytes: 1 << 20, bytes_per_token: 16, min_admit_tokens: 1 } } }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub policy: String,
    pub requests: usize,
    pub hits: usize,
    pub hit_tokens: usize,
    pub requested_tokens: usize,
    pub saved_tokens: usize,
    pub evictions: usize,
    pub peak_bytes: usize,
    pub final_bytes: usize,
    pub capacity_bytes: usize,
    pub prefill_saved_fraction: f64,
    pub requests_detail: Vec<RequestResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestResult { pub id: String, pub hit_depth: usize, pub saved_tokens: usize, pub admitted_tokens: usize }

#[derive(Clone, Debug)]
struct Node { parent: Option<usize>, token: Option<u32>, children: HashMap<u32, usize>, last: u64, frequency: u64, active: bool }

pub struct Simulator { config: Config, policy: Policy, nodes: Vec<Node>, bytes: usize, evictions: usize, clock: u64 }

impl Simulator {
    pub fn new(config: Config, policy: Policy) -> Result<Self, String> {
        if config.bytes_per_token == 0 { return Err("bytes_per_token must be positive".into()); }
        Ok(Self { config, policy, nodes: vec![Node { parent: None, token: None, children: HashMap::new(), last: 0, frequency: 0, active: true }], bytes: 0, evictions: 0, clock: 0 })
    }

    fn longest_hit(&mut self, tokens: &[u32]) -> usize {
        let mut at = 0;
        let mut depth = 0;
        for token in tokens {
            let Some(&child) = self.nodes[at].children.get(token) else { break; };
            if !self.nodes[child].active { break; }
            at = child;
            depth += 1;
            self.nodes[at].last = self.clock;
            self.nodes[at].frequency = self.nodes[at].frequency.saturating_add(1);
        }
        depth
    }

    fn remove_node(&mut self, id: usize) {
        if !self.nodes[id].active { return; }
        let parent = self.nodes[id].parent.unwrap();
        let token = self.nodes[id].token.unwrap();
        self.nodes[parent].children.remove(&token);
        let mut stack = vec![id];
        while let Some(index) = stack.pop() {
            if self.nodes[index].active {
                self.nodes[index].active = false;
                self.bytes -= self.config.bytes_per_token;
                stack.extend(self.nodes[index].children.values().copied());
            }
        }
        self.evictions += 1;
    }

    fn candidate(&self) -> Option<usize> {
        self.nodes.iter().enumerate().skip(1).filter(|(_, n)| n.active && n.children.is_empty()).min_by(|(ia, a), (ib, b)| {
            let ka = match self.policy { Policy::Lru => (a.last as u128, *ia as u128), Policy::Frequency => (a.frequency as u128, *ia as u128), Policy::SizeAware => ((a.frequency as u128 + 1) * self.config.bytes_per_token as u128, *ia as u128) };
            let kb = match self.policy { Policy::Lru => (b.last as u128, *ib as u128), Policy::Frequency => (b.frequency as u128, *ib as u128), Policy::SizeAware => ((b.frequency as u128 + 1) * self.config.bytes_per_token as u128, *ib as u128) };
            ka.cmp(&kb)
        }).map(|(i, _)| i)
    }

    pub fn run(&mut self, requests: &[Request]) -> Report {
        let mut report = Report { policy: self.policy.name().into(), capacity_bytes: self.config.capacity_bytes, ..Report::default() };
        for request in requests {
            self.clock = self.clock.saturating_add(1);
            let hit = self.longest_hit(&request.tokens);
            report.requests += 1;
            report.requested_tokens += request.tokens.len();
            report.hits += usize::from(hit > 0);
            report.hit_tokens += hit;
            report.saved_tokens += hit;
            let mut admitted = 0;
            for token in request.tokens.iter().skip(hit) {
                if request.tokens.len() - hit < self.config.min_admit_tokens || self.config.capacity_bytes < self.config.bytes_per_token { break; }
                while self.bytes + self.config.bytes_per_token > self.config.capacity_bytes {
                    let Some(victim) = self.candidate() else { break; };
                    self.remove_node(victim);
                }
                if self.bytes + self.config.bytes_per_token > self.config.capacity_bytes { break; }
                let parent = if admitted == 0 { self.node_for_prefix(&request.tokens[..hit]) } else { self.node_for_prefix(&request.tokens[..hit + admitted]) };
                let index = self.nodes.len();
                self.nodes.push(Node { parent: Some(parent), token: Some(*token), children: HashMap::new(), last: self.clock, frequency: 0, active: true });
                self.nodes[parent].children.insert(*token, index);
                self.bytes += self.config.bytes_per_token;
                admitted += 1;
            }
            report.requests_detail.push(RequestResult { id: request.id.clone(), hit_depth: hit, saved_tokens: hit, admitted_tokens: admitted });
            report.peak_bytes = report.peak_bytes.max(self.bytes);
        }
        report.evictions = self.evictions;
        report.final_bytes = self.bytes;
        report.prefill_saved_fraction = if report.requested_tokens == 0 { 0.0 } else { report.saved_tokens as f64 / report.requested_tokens as f64 };
        report
    }

    fn node_for_prefix(&self, prefix: &[u32]) -> usize { let mut at = 0; for t in prefix { let Some(&n) = self.nodes[at].children.get(t) else { break; }; at = n; } at }
}

pub fn synthetic(seed: u64, count: usize, max_tokens: usize) -> Vec<Request> {
    let mut state = seed;
    let mut result = Vec::with_capacity(count);
    for i in 0..count {
        state ^= state << 13; state ^= state >> 7; state ^= state << 17;
        let group = (state % 8) as u32;
        let len = if max_tokens == 0 { 0 } else { 4 + ((state >> 8) as usize % max_tokens.saturating_sub(3).max(1)) };
        let mut tokens = vec![10_000 + group, 20_000 + group, 30_000 + group];
        for j in 3..len { tokens.push(((state.rotate_left((j % 63) as u32) >> 16) % 128) as u32); }
        result.push(Request { id: format!("synthetic-{i}"), timestamp: i as u64, tokens });
    }
    result
}

pub fn parse_jsonl<R: Read>(reader: R, max_bytes: usize, max_requests: usize) -> Result<Vec<Request>, String> {
    let mut out = Vec::new(); let mut total = 0usize;
    for (line_no, line) in std::io::BufReader::new(reader).lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?; total = total.saturating_add(line.len());
        if total > max_bytes { return Err("trace exceeds byte limit".into()); }
        if line.trim().is_empty() { continue; }
        if out.len() >= max_requests { return Err("trace exceeds request limit".into()); }
        out.push(parse_request(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?);
    }
    Ok(out)
}

fn parse_request(line: &str) -> Result<Request, String> {
    let id = json_string(line, "id").ok_or("missing string id")?;
    let timestamp = json_number(line, "timestamp").ok_or("missing nonnegative timestamp")?;
    let start = line.find("\"tokens\"").ok_or("missing tokens")?;
    let rest = &line[start..]; let open = rest.find('[').ok_or("tokens must be an array")?;
    let close = rest[open + 1..].find(']').ok_or("unterminated tokens")? + open + 1;
    let body = &rest[open + 1..close]; let mut tokens = Vec::new();
    if !body.trim().is_empty() { for item in body.split(',') { tokens.push(item.trim().parse::<u32>().map_err(|_| "tokens must be unsigned integers")?); } }
    Ok(Request { id, timestamp, tokens })
}

fn json_string(line: &str, key: &str) -> Option<String> { let marker = format!("\"{key}\""); let start = line.find(&marker)? + marker.len(); let rest = line[start..].trim_start().strip_prefix(':')?.trim_start(); let body = rest.strip_prefix('"')?; let end = body.find('"')?; Some(body[..end].to_string()) }
fn json_number(line: &str, key: &str) -> Option<u64> { let marker = format!("\"{key}\""); let start = line.find(&marker)? + marker.len(); let rest = line[start..].trim_start().strip_prefix(':')?.trim_start(); let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len()); rest[..end].parse().ok() }

#[cfg(test)]
mod tests {
    use super::*;
    fn req(id: &str, tokens: &[u32]) -> Request { Request { id: id.into(), timestamp: 0, tokens: tokens.into() } }
    #[test]
    fn trie_depth_and_capacity_are_exact() {
        let requests = vec![req("a", &[1,2,3]), req("b", &[1,2,4]), req("c", &[9])];
        let mut sim = Simulator::new(Config { capacity_bytes: 4, bytes_per_token: 1, min_admit_tokens: 1 }, Policy::Lru).unwrap();
        let r = sim.run(&requests);
        assert_eq!(r.requests_detail.iter().map(|x| x.hit_depth).collect::<Vec<_>>(), vec![0,2,0]);
        assert_eq!(r.hit_tokens, 2); assert_eq!(r.peak_bytes, 4); assert_eq!(r.final_bytes, 4); assert_eq!(r.evictions, 1);
    }
    #[test]
    fn synthetic_run_is_repeatable_and_jsonl_is_bounded() {
        let input = synthetic(42, 30, 12);
        let mut a = Simulator::new(Config::default(), Policy::Frequency).unwrap();
        let mut b = Simulator::new(Config::default(), Policy::Frequency).unwrap();
        assert_eq!(a.run(&input), b.run(&input));
        assert!(parse_jsonl(b"{\"id\":\"a\",\"timestamp\":0,\"tokens\":[1]}\n".as_slice(), 5, 2).is_err());
    }
}
