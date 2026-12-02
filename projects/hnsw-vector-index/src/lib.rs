use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    SquaredL2,
    Cosine,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VectorStore {
    dimension: usize,
    metric: Metric,
    vectors: Vec<Vec<f32>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexError {
    ZeroDimension,
    InvalidParameter(&'static str),
    DimensionMismatch,
    NonFinite,
    ZeroNorm,
    EmptyIndex,
}
impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for IndexError {}

impl VectorStore {
    pub fn new(dimension: usize, metric: Metric) -> Result<Self, IndexError> {
        if dimension == 0 {
            return Err(IndexError::ZeroDimension);
        }
        Ok(Self {
            dimension,
            metric,
            vectors: Vec::new(),
        })
    }
    pub fn insert(&mut self, vector: Vec<f32>) -> Result<usize, IndexError> {
        self.validate(&vector)?;
        let id = self.vectors.len();
        self.vectors.push(vector);
        Ok(id)
    }
    fn validate(&self, v: &[f32]) -> Result<(), IndexError> {
        if v.len() != self.dimension {
            return Err(IndexError::DimensionMismatch);
        }
        if v.iter().any(|x| !x.is_finite()) {
            return Err(IndexError::NonFinite);
        }
        if self.metric == Metric::Cosine && v.iter().all(|x| *x == 0.0) {
            return Err(IndexError::ZeroNorm);
        }
        Ok(())
    }
    pub fn dimension(&self) -> usize {
        self.dimension
    }
    pub fn metric(&self) -> Metric {
        self.metric
    }
    pub fn len(&self) -> usize {
        self.vectors.len()
    }
    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }
    pub fn vector(&self, id: usize) -> &[f32] {
        &self.vectors[id]
    }
    fn distance(&self, a: &[f32], b: &[f32]) -> f32 {
        match self.metric {
            Metric::SquaredL2 => a
                .iter()
                .zip(b)
                .map(|(x, y)| {
                    let d = x - y;
                    d * d
                })
                .sum(),
            Metric::Cosine => {
                let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
                let aa: f32 = a.iter().map(|x| x * x).sum();
                let bb: f32 = b.iter().map(|x| x * x).sum();
                (1.0 - dot / (aa.sqrt() * bb.sqrt())).max(0.0)
            }
        }
    }
    pub fn exact_search(&self, query: &[f32], k: usize) -> Result<Vec<(usize, f32)>, IndexError> {
        self.validate(query)?;
        let mut out: Vec<_> = self
            .vectors
            .iter()
            .enumerate()
            .map(|(i, v)| (i, self.distance(query, v)))
            .collect();
        out.sort_by(order_pair);
        out.truncate(k);
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    distance: f32,
    id: usize,
}
fn order_pair(a: &(usize, f32), b: &(usize, f32)) -> Ordering {
    a.1.total_cmp(&b.1).then(a.0.cmp(&b.0))
}
impl PartialEq for Candidate {
    fn eq(&self, o: &Self) -> bool {
        self.distance.to_bits() == o.distance.to_bits() && self.id == o.id
    }
}
impl Eq for Candidate {}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Candidate {
    fn cmp(&self, o: &Self) -> Ordering {
        self.distance
            .total_cmp(&o.distance)
            .then(self.id.cmp(&o.id))
    }
}

#[derive(Clone, Debug)]
pub struct HnswConfig {
    pub m: usize,
    pub ef_construction: usize,
    pub ef_search: usize,
    pub seed: u64,
}
impl Default for HnswConfig {
    fn default() -> Self {
        Self {
            m: 8,
            ef_construction: 64,
            ef_search: 32,
            seed: 42,
        }
    }
}
#[derive(Clone, Debug)]
struct Node {
    level: usize,
    neighbors: Vec<Vec<usize>>,
}
#[derive(Clone, Debug)]
pub struct HnswIndex {
    store: VectorStore,
    nodes: Vec<Node>,
    entry: Option<usize>,
    max_level: usize,
    config: HnswConfig,
    random: u64,
}
impl HnswIndex {
    pub fn new(dimension: usize, metric: Metric, config: HnswConfig) -> Result<Self, IndexError> {
        if config.m < 2 {
            return Err(IndexError::InvalidParameter("m must be at least 2"));
        }
        if config.ef_construction < config.m || config.ef_search == 0 {
            return Err(IndexError::InvalidParameter(
                "ef_construction must be >= m and ef_search positive",
            ));
        }
        Ok(Self {
            store: VectorStore::new(dimension, metric)?,
            nodes: Vec::new(),
            entry: None,
            max_level: 0,
            random: config.seed,
            config,
        })
    }
    pub fn len(&self) -> usize {
        self.store.len()
    }
    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }
    pub fn levels(&self) -> impl Iterator<Item = usize> + '_ {
        self.nodes.iter().map(|node| node.level)
    }
    pub fn config(&self) -> &HnswConfig {
        &self.config
    }
    pub fn vector(&self, id: usize) -> &[f32] {
        self.store.vector(id)
    }
    pub fn exact_search(&self, query: &[f32], k: usize) -> Result<Vec<(usize, f32)>, IndexError> {
        self.store.exact_search(query, k)
    }
    fn rng(&mut self) -> u64 {
        self.random = self.random.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.random;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn level(&mut self) -> usize {
        let mut level = 0;
        while level < 32 && self.rng().is_multiple_of((self.config.m as u64).max(2)) {
            level += 1;
        }
        level
    }
    fn greedy(&self, query: &[f32], mut current: usize, level: usize) -> usize {
        loop {
            let mut best = current;
            let mut d = self.store.distance(query, self.store.vector(current));
            for &n in self.nodes[current]
                .neighbors
                .get(level)
                .into_iter()
                .flatten()
            {
                let nd = self.store.distance(query, self.store.vector(n));
                if nd.total_cmp(&d) == Ordering::Less
                    || (nd.total_cmp(&d) == Ordering::Equal && n < best)
                {
                    best = n;
                    d = nd
                }
            }
            if best == current {
                return current;
            }
            current = best
        }
    }
    fn search_layer(
        &self,
        query: &[f32],
        starts: &[usize],
        ef: usize,
        level: usize,
    ) -> Vec<(usize, f32)> {
        let mut visited = HashSet::new();
        let mut candidates = BinaryHeap::new();
        let mut best = BinaryHeap::new();
        for &id in starts {
            let d = self.store.distance(query, self.store.vector(id));
            visited.insert(id);
            let c = Candidate { distance: d, id };
            candidates.push(ReverseCandidate(c));
            best.push(c);
        }
        while let Some(ReverseCandidate(c)) = candidates.pop() {
            let worst = best.peek().copied().unwrap();
            if best.len() >= ef && c > worst {
                break;
            }
            for &n in self.nodes[c.id].neighbors.get(level).into_iter().flatten() {
                if !visited.insert(n) {
                    continue;
                }
                let x = Candidate {
                    distance: self.store.distance(query, self.store.vector(n)),
                    id: n,
                };
                if best.len() < ef || x < *best.peek().unwrap() {
                    candidates.push(ReverseCandidate(x));
                    best.push(x);
                    if best.len() > ef {
                        best.pop();
                    }
                }
            }
        }
        let mut out: Vec<_> = best.into_iter().map(|x| (x.id, x.distance)).collect();
        out.sort_by(order_pair);
        out
    }
    pub fn insert(&mut self, v: Vec<f32>) -> Result<usize, IndexError> {
        self.store.validate(&v)?;
        let id = self.store.len();
        let level = self.level();
        self.store.vectors.push(v);
        self.nodes.push(Node {
            level,
            neighbors: vec![Vec::new(); level + 1],
        });
        let Some(mut entry) = self.entry else {
            self.entry = Some(id);
            self.max_level = level;
            return Ok(id);
        };
        let q = self.store.vector(id).to_vec();
        for l in ((level + 1)..=self.max_level).rev() {
            entry = self.greedy(&q, entry, l);
        }
        for l in (0..=level.min(self.max_level)).rev() {
            let found = self.search_layer(&q, &[entry], self.config.ef_construction, l);
            let chosen: Vec<usize> = found.into_iter().take(self.config.m).map(|x| x.0).collect();
            for &n in &chosen {
                self.nodes[id].neighbors[l].push(n);
                self.nodes[n].neighbors[l].push(id);
                let cap = if l == 0 {
                    self.config.m * 2
                } else {
                    self.config.m
                };
                if self.nodes[n].neighbors[l].len() > cap {
                    let nq = self.store.vector(n).to_vec();
                    self.nodes[n].neighbors[l].sort_by(|a, b| {
                        self.store
                            .distance(&nq, self.store.vector(*a))
                            .total_cmp(&self.store.distance(&nq, self.store.vector(*b)))
                            .then(a.cmp(b))
                    });
                    self.nodes[n].neighbors[l].truncate(cap);
                }
            }
            if let Some((next, _)) = found_first(&self.nodes[id].neighbors[l], &self.store, &q) {
                entry = next;
            }
        }
        if level > self.max_level {
            self.entry = Some(id);
            self.max_level = level;
        }
        Ok(id)
    }
    pub fn search(&self, query: &[f32], k: usize) -> Result<Vec<(usize, f32)>, IndexError> {
        self.store.validate(query)?;
        if self.is_empty() {
            return Err(IndexError::EmptyIndex);
        }
        if k == 0 {
            return Ok(Vec::new());
        }
        let mut ep = self.entry.unwrap();
        for l in (1..=self.max_level).rev() {
            ep = self.greedy(query, ep, l);
        }
        Ok(self
            .search_layer(query, &[ep], self.config.ef_search.max(k), 0)
            .into_iter()
            .take(k)
            .collect())
    }
    pub fn estimated_bytes(&self) -> usize {
        let vectors = self
            .store
            .vectors
            .iter()
            .map(|v| v.len() * std::mem::size_of::<f32>())
            .sum::<usize>();
        let edges = self
            .nodes
            .iter()
            .map(|n| {
                n.neighbors
                    .iter()
                    .map(|x| x.len() * std::mem::size_of::<usize>())
                    .sum::<usize>()
                    + n.neighbors.len() * std::mem::size_of::<Vec<usize>>()
            })
            .sum::<usize>();
        vectors + edges + self.nodes.len() * std::mem::size_of::<Node>()
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ReverseCandidate(Candidate);
impl Ord for ReverseCandidate {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.cmp(&self.0)
    }
}
impl PartialOrd for ReverseCandidate {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
fn found_first(ids: &[usize], store: &VectorStore, q: &[f32]) -> Option<(usize, f32)> {
    ids.iter()
        .map(|&id| (id, store.distance(q, store.vector(id))))
        .min_by(order_pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_graph_search_and_exact_quality() {
        let config = HnswConfig {
            m: 6,
            ef_construction: 40,
            ef_search: 48,
            seed: 9,
        };
        let points: Vec<Vec<f32>> = (0..180)
            .map(|i| {
                let x = i as f32 / 12.0;
                vec![x, x.sin(), x.cos()]
            })
            .collect();
        let mut a = HnswIndex::new(3, Metric::SquaredL2, config.clone()).unwrap();
        let mut b = HnswIndex::new(3, Metric::SquaredL2, config).unwrap();
        for v in &points {
            a.insert(v.clone()).unwrap();
            b.insert(v.clone()).unwrap();
        }
        let q = vec![4.37, 0.7, -0.2];
        let ra = a.search(&q, 10).unwrap();
        assert_eq!(ra, b.search(&q, 10).unwrap());
        let exact = a.store.exact_search(&q, 10).unwrap();
        let hit = ra
            .iter()
            .filter(|x| exact.iter().any(|y| y.0 == x.0))
            .count();
        assert!(hit >= 8);
        assert!(a.estimated_bytes() > points.iter().map(|v| v.len() * 4).sum::<usize>());
    }
    #[test]
    fn vector_validation_and_small_index() {
        let mut s = VectorStore::new(2, Metric::Cosine).unwrap();
        assert_eq!(s.insert(vec![0.0, 0.0]), Err(IndexError::ZeroNorm));
        assert_eq!(s.insert(vec![1.0]), Err(IndexError::DimensionMismatch));
        assert_eq!(s.insert(vec![f32::NAN, 1.0]), Err(IndexError::NonFinite));
        let mut h = HnswIndex::new(
            2,
            Metric::Cosine,
            HnswConfig {
                m: 2,
                ef_construction: 4,
                ef_search: 4,
                seed: 1,
            },
        )
        .unwrap();
        h.insert(vec![1.0, 0.0]).unwrap();
        h.insert(vec![0.0, 1.0]).unwrap();
        assert_eq!(h.search(&[0.9, 0.1], 1).unwrap()[0].0, 0);
    }
}
