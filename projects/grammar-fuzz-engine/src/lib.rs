use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Rule {
    Null,
    Bool,
    Integer { min: i64, max: i64 },
    Number { min: f64, max: f64 },
    String { alphabet: String, min_len: usize, max_len: usize },
    Enum { values: Vec<Value> },
    Array { items: Box<Rule>, min_len: usize, max_len: usize },
    Object { fields: BTreeMap<String, Rule>, required: Vec<String>, additional: bool },
    Ref { name: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Grammar { pub root: Rule, #[serde(default)] pub definitions: BTreeMap<String, Rule> }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Limits { pub max_depth: usize, pub max_bytes: usize, pub max_nodes: usize }
impl Default for Limits { fn default() -> Self { Self { max_depth: 8, max_bytes: 16_384, max_nodes: 2_000 } } }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostic { pub path: String, pub message: String }

impl Grammar {
    pub fn validate(&self) -> Vec<Diagnostic> {
        fn walk(rule: &Rule, path: &str, defs: &BTreeMap<String, Rule>, out: &mut Vec<Diagnostic>, stack: &mut Vec<String>) {
            match rule {
                Rule::Integer { min, max } if min > max => out.push(Diagnostic { path: path.into(), message: "minimum exceeds maximum".into() }),
                Rule::Number { min, max } if !min.is_finite() || !max.is_finite() || min > max => out.push(Diagnostic { path: path.into(), message: "numeric bounds must be finite and ordered".into() }),
                Rule::String { alphabet, min_len, max_len } if min_len > max_len || (*max_len > 0 && alphabet.is_empty()) => out.push(Diagnostic { path: path.into(), message: "invalid string bounds or empty alphabet".into() }),
                Rule::Array { items, min_len, max_len } => { if min_len > max_len { out.push(Diagnostic { path: path.into(), message: "array minimum exceeds maximum".into() }); } walk(items, &format!("{path}[]"), defs, out, stack); },
                Rule::Enum { values } if values.is_empty() => out.push(Diagnostic { path: path.into(), message: "enum must contain a value".into() }),
                Rule::Object { fields, required, .. } => { for key in required { if !fields.contains_key(key) { out.push(Diagnostic { path: path.into(), message: format!("required field {key:?} has no production") }); } } for (key, value) in fields { walk(value, &format!("{path}.{key}"), defs, out, stack); } },
                Rule::Ref { name } => match defs.get(name) { None => out.push(Diagnostic { path: path.into(), message: format!("unknown reference {name:?}") }), Some(target) if stack.contains(name) => { /* recursive edge is bounded at runtime */ let _ = target; }, Some(target) => { stack.push(name.clone()); walk(target, &format!("{path}<&{name}>"), defs, out, stack); stack.pop(); } },
                _ => {}
            }
        }
        let mut out = Vec::new(); walk(&self.root, "$", &self.definitions, &mut out, &mut Vec::new());
        for (name, rule) in &self.definitions { walk(rule, &format!("definitions.{name}"), &self.definitions, &mut out, &mut vec![name.clone()]); }
        out
    }

    pub fn generate(&self, seed: u64, limits: &Limits) -> Result<Value, String> {
        let mut rng = Rng::new(seed); let mut nodes = 0;
        let value = gen(&self.root, &self.definitions, limits, 0, &mut nodes, &mut rng, &mut Vec::new())?;
        check_budget(&value, limits)?; Ok(value)
    }

    pub fn mutate(&self, input: &Value, seed: u64, limits: &Limits) -> Result<Value, String> {
        let mut rng = Rng::new(seed); let mut value = input.clone();
        for _ in 0..8 {
            let path = pick_path(&value, &mut rng);
            let replacement = gen(&self.root, &self.definitions, limits, 0, &mut 0, &mut rng, &mut Vec::new())?;
            if path.is_empty() { value = replacement; } else { replace(&mut value, &path, replacement); }
            if check_budget(&value, limits).is_ok() { return Ok(value); }
        }
        let value = self.generate(seed, limits)?; check_budget(&value, limits)?; Ok(value)
    }
}

fn gen(rule: &Rule, defs: &BTreeMap<String, Rule>, limits: &Limits, depth: usize, nodes: &mut usize, rng: &mut Rng, refs: &mut Vec<String>) -> Result<Value, String> {
    *nodes += 1; if *nodes > limits.max_nodes { return Err("node budget exceeded".into()); }
    if depth > limits.max_depth { return Ok(Value::Null); }
    Ok(match rule {
        Rule::Null => Value::Null, Rule::Bool => Value::Bool(rng.next() & 1 != 0),
        Rule::Integer { min, max } => Value::from(*min + (rng.next() % ((*max as i128 - *min as i128 + 1) as u64).max(1)) as i64),
        Rule::Number { min, max } => Value::from(*min + (*max - *min) * ((rng.next() as f64) / u64::MAX as f64)),
        Rule::String { alphabet, min_len, max_len } => { let chars: Vec<char> = alphabet.chars().collect(); let len = choose(*min_len, *max_len, rng); Value::String((0..len).map(|_| chars[(rng.next() as usize) % chars.len()]).collect()) },
        Rule::Enum { values } => values[(rng.next() as usize) % values.len()].clone(),
        Rule::Array { items, min_len, max_len } => { let available = limits.max_nodes.saturating_sub(*nodes); let len = choose(*min_len, (*max_len).min(available), rng); Value::Array((0..len).map(|_| gen(items, defs, limits, depth + 1, nodes, rng, refs)).collect::<Result<_, _>>()?) },
        Rule::Object { fields, required, .. } => { let mut map = Map::new(); for (key, field) in fields { if required.contains(key) || rng.next().is_multiple_of(2) { map.insert(key.clone(), gen(field, defs, limits, depth + 1, nodes, rng, refs)?); } } Value::Object(map) },
        Rule::Ref { name } => { if refs.contains(name) { Value::Null } else { let target = defs.get(name).ok_or_else(|| format!("unknown reference {name}"))?; refs.push(name.clone()); let value = gen(target, defs, limits, depth + 1, nodes, rng, refs)?; refs.pop(); value } },
    })
}
fn choose(min: usize, max: usize, rng: &mut Rng) -> usize { if max <= min { min } else { min + (rng.next() as usize) % (max - min + 1) } }
fn check_budget(v: &Value, l: &Limits) -> Result<(), String> { let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?.len(); fn count(v: &Value) -> usize { 1 + match v { Value::Array(a) => a.iter().map(count).sum(), Value::Object(m) => m.values().map(count).sum(), _ => 0 } } if bytes > l.max_bytes { Err("byte budget exceeded".into()) } else if count(v) > l.max_nodes { Err("node budget exceeded".into()) } else { Ok(()) } }
fn pick_path(v: &Value, rng: &mut Rng) -> Vec<String> { match v { Value::Array(a) if !a.is_empty() => { let i = rng.next() as usize % a.len(); let mut p = vec![format!("#{i}")]; p.extend(pick_path(&a[i], rng)); p }, Value::Object(m) if !m.is_empty() => { let keys: Vec<_> = m.keys().collect(); let k = keys[rng.next() as usize % keys.len()]; let mut p = vec![k.clone()]; p.extend(pick_path(&m[k], rng)); p }, _ => Vec::new() } }
fn replace(v: &mut Value, path: &[String], new: Value) { if path.is_empty() { *v = new; return; }
    if let Some(i) = path[0].strip_prefix('#').and_then(|s| s.parse::<usize>().ok()) { if let Some(x) = v.as_array_mut().and_then(|a| a.get_mut(i)) { replace(x, &path[1..], new); } }
    else if let Some(x) = v.as_object_mut().and_then(|m| m.get_mut(&path[0])) { replace(x, &path[1..], new); } }

#[derive(Default, Serialize, Deserialize)]
pub struct Corpus { digests: BTreeSet<String>, fingerprints: BTreeSet<String>, pub cases: u64, pub novel_inputs: u64, pub novel_fingerprints: u64 }
impl Corpus {
    pub fn observe(&mut self, value: &Value) -> (String, bool, bool) { let canonical = serde_json::to_string(value).unwrap_or_default(); let digest = format!("{:016x}", hash(canonical.as_bytes())); let fingerprint = fingerprint(value); self.cases += 1; let new_input = self.digests.insert(digest.clone()); let new_fp = self.fingerprints.insert(fingerprint); self.novel_inputs += u64::from(new_input); self.novel_fingerprints += u64::from(new_fp); (digest, new_input, new_fp) }
}
fn fingerprint(v: &Value) -> String { match v { Value::Null => "null".into(), Value::Bool(_) => "bool".into(), Value::Number(n) if n.is_i64() => "integer".into(), Value::Number(_) => "number".into(), Value::String(_) => "string".into(), Value::Array(a) => format!("array:{}", a.len().min(8)), Value::Object(m) => format!("object:{}", m.keys().cloned().collect::<Vec<_>>().join(",")) } }
pub fn hash(bytes: &[u8]) -> u64 { bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)) }
struct Rng(u64); impl Rng { fn new(seed: u64) -> Self { Self(seed) } fn next(&mut self) -> u64 { self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15); let mut z = self.0; z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9); z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb); z ^ (z >> 31) } }

#[cfg(test)] mod tests {
    use super::*;
    fn grammar() -> Grammar { Grammar { root: Rule::Object { fields: BTreeMap::from([("items".into(), Rule::Array { items: Box::new(Rule::Enum { values: vec![Value::Null, Value::Bool(true), Value::from(2)] }), min_len: 1, max_len: 3 })]), required: vec!["items".into()], additional: false }, definitions: BTreeMap::new() } }
    #[test] fn seeded_generation_and_corpus_are_deterministic() { let g = grammar(); let a = g.generate(7, &Limits::default()).unwrap(); assert_eq!(a, g.generate(7, &Limits::default()).unwrap()); let mut c = Corpus::default(); let first = c.observe(&a); assert!(first.1); assert!(!c.observe(&a).1); assert_eq!(c.cases, 2); }
    #[test] fn validates_and_mutates_within_budget() { let g = grammar(); assert!(g.validate().is_empty()); let v = g.generate(1, &Limits::default()).unwrap(); assert!(check_budget(&g.mutate(&v, 99, &Limits::default()).unwrap(), &Limits::default()).is_ok()); }
}
