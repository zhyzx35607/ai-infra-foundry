use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, PartialEq)]
enum J {
    Obj(BTreeMap<String, J>),
    Str(String),
    Num(u64),
    Other,
}
struct P<'a> {
    b: &'a [u8],
    i: usize,
    n: usize,
}
impl<'a> P<'a> {
    fn parse(s: &'a str) -> Result<J, String> {
        let mut p = Self {
            b: s.as_bytes(),
            i: 0,
            n: 0,
        };
        let v = p.val(0)?;
        p.ws();
        if p.i != p.b.len() {
            return Err("trailing JSON".into());
        }
        Ok(v)
    }
    fn ws(&mut self) {
        while self.b.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1
        }
    }
    fn val(&mut self, d: usize) -> Result<J, String> {
        self.ws();
        self.n += 1;
        if self.n > 10000 || d > 32 {
            return Err("JSON resource limit".into());
        }
        match self.b.get(self.i).copied() {
            Some(b'{') => self.obj(d + 1),
            Some(b'"') => self.string().map(J::Str),
            Some(b'0'..=b'9') => {
                let a = self.i;
                while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                    self.i += 1
                }
                Ok(J::Num(
                    std::str::from_utf8(&self.b[a..self.i])
                        .unwrap()
                        .parse()
                        .map_err(|_| "integer overflow")?,
                ))
            }
            Some(b't') => {
                self.i += 4;
                Ok(J::Other)
            }
            Some(b'f') => {
                self.i += 5;
                Ok(J::Other)
            }
            Some(b'n') => {
                self.i += 4;
                Ok(J::Other)
            }
            _ => Err("invalid JSON value".into()),
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut s = String::new();
        while let Some(&b) = self.b.get(self.i) {
            self.i += 1;
            match b {
                b'"' => return Ok(s),
                b'\\' => {
                    let x = *self.b.get(self.i).ok_or("truncated escape")?;
                    self.i += 1;
                    s.push(match x {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'"' => '"',
                        b'\\' => '\\',
                        _ => return Err("unsupported escape".into()),
                    })
                }
                0..=31 => return Err("control character".into()),
                _ => s.push(b as char),
            }
        }
        Err("unterminated string".into())
    }
    fn obj(&mut self, d: usize) -> Result<J, String> {
        self.i += 1;
        let mut o = BTreeMap::new();
        self.ws();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Ok(J::Obj(o));
        }
        loop {
            self.ws();
            if self.b.get(self.i) != Some(&b'"') {
                return Err("expected key".into());
            }
            let k = self.string()?;
            self.ws();
            if self.b.get(self.i) != Some(&b':') {
                return Err("expected colon".into());
            }
            self.i += 1;
            let v = self.val(d)?;
            o.insert(k, v);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("expected comma or brace".into()),
            }
        }
        Ok(J::Obj(o))
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    Before,
    After,
    Equal,
    Concurrent,
}
pub fn compare(a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>) -> Order {
    let keys: BTreeSet<_> = a.keys().chain(b.keys()).collect();
    let (mut l, mut g) = (false, false);
    for k in keys {
        let (x, y) = (*a.get(k).unwrap_or(&0), *b.get(k).unwrap_or(&0));
        l |= x < y;
        g |= x > y
    }
    match (l, g) {
        (true, false) => Order::Before,
        (false, true) => Order::After,
        (false, false) => Order::Equal,
        _ => Order::Concurrent,
    }
}
fn field<'a>(j: &'a J, k: &str) -> Option<&'a J> {
    if let J::Obj(m) = j {
        m.get(k)
    } else {
        None
    }
}
fn id(j: &J, i: usize) -> String {
    match field(j, "id") {
        Some(J::Str(s)) => s.clone(),
        _ => i.to_string(),
    }
}
fn quote(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}
pub fn analyze(input: &str, max_nodes: usize) -> String {
    let (mut ev, mut ds) = (Vec::<J>::new(), Vec::<String>::new());
    for (line, s) in input.lines().enumerate() {
        if s.trim().is_empty() {
            continue;
        }
        match P::parse(s) {
            Ok(J::Obj(_)) => ev.push(P::parse(s).unwrap()),
            Ok(_) => ds.push(format!(
                "{{\"line\":{},\"code\":\"malformed_event\"}}",
                line + 1
            )),
            Err(_) => ds.push(format!(
                "{{\"line\":{},\"code\":\"malformed_json\"}}",
                line + 1
            )),
        }
    }
    let (mut cs, mut good, mut nodes) = (Vec::new(), Vec::new(), BTreeSet::new());
    for (i, e) in ev.iter().enumerate() {
        let mut c = BTreeMap::new();
        let mut ok = true;
        if let Some(J::Obj(m)) = field(e, "clock") {
            for (n, v) in m {
                if n.is_empty() {
                    ok = false;
                    continue;
                }
                if let J::Num(x) = v {
                    c.insert(n.clone(), *x);
                    nodes.insert(n.clone());
                } else {
                    ok = false
                }
            }
        } else {
            ok = false
        }
        if !ok {
            ds.push(format!("{{\"event\":{},\"code\":\"invalid_clock\"}}", i))
        }
        if nodes.len() > max_nodes {
            ok = false;
            ds.push(format!("{{\"event\":{},\"code\":\"node_limit\"}}", i))
        }
        cs.push(c);
        good.push(ok)
    }
    let mut edges = vec![BTreeSet::new(); ev.len()];
    let has_owners = ev
        .iter()
        .any(|event| matches!(field(event, "node"), Some(J::Str(_))));
    let mut prev = BTreeMap::<String, (usize, u64)>::new();
    for i in 0..ev.len() {
        if !good[i] {
            continue;
        }
        for (n, &v) in &cs[i] {
            if has_owners && !matches!(field(&ev[i], "node"), Some(J::Str(owner)) if owner == n) {
                continue;
            }
            if let Some(&(p, x)) = prev.get(n) {
                if v <= x {
                    ds.push(format!(
                        "{{\"event\":{},\"code\":\"inconsistent_clock\"}}",
                        i
                    ))
                } else {
                    edges[p].insert(i);
                }
            }
            if v > 0 {
                prev.insert(n.clone(), (i, v));
            }
        }
    }
    for i in 0..ev.len() {
        for j in i + 1..ev.len() {
            if good[i] && good[j] && compare(&cs[i], &cs[j]) == Order::Before {
                edges[i].insert(j);
            }
        }
    }
    let mut indeg = vec![0; ev.len()];
    for e in &edges {
        for &j in e {
            indeg[j] += 1
        }
    }
    let mut q = VecDeque::new();
    for (i, &d) in indeg.iter().enumerate() {
        if d == 0 {
            q.push_back(i)
        }
    }
    let mut seen = 0;
    while let Some(i) = q.pop_front() {
        seen += 1;
        for &j in &edges[i] {
            indeg[j] -= 1;
            if indeg[j] == 0 {
                q.push_back(j)
            }
        }
    }
    if seen < ev.len() {
        ds.push("{\"code\":\"causal_cycle\"}".into())
    }
    let mut pred = Vec::new();
    let mut conc = Vec::new();
    let mut wit = Vec::new();
    for i in 0..ev.len() {
        let p = (0..ev.len())
            .filter(|&j| j != i && good[i] && good[j] && compare(&cs[j], &cs[i]) == Order::Before)
            .map(|j| quote(&id(&ev[j], j)))
            .collect::<Vec<_>>()
            .join(",");
        pred.push(format!(
            "{{\"event\":{},\"predecessors\":[{}]}}",
            quote(&id(&ev[i], i)),
            p
        ));
        for j in i + 1..ev.len() {
            if good[i] && good[j] && compare(&cs[i], &cs[j]) == Order::Concurrent {
                conc.push(format!(
                    "[{},{}]",
                    quote(&id(&ev[i], i)),
                    quote(&id(&ev[j], j))
                ))
            }
        }
        for &j in &edges[i] {
            wit.push(format!(
                "{{\"from\":{},\"to\":{},\"path\":[{},{}]}}",
                quote(&id(&ev[i], i)),
                quote(&id(&ev[j], j)),
                quote(&id(&ev[i], i)),
                quote(&id(&ev[j], j))
            ))
        }
    }
    format!("{{\"version\":1,\"events\":{},\"nodes\":[{}],\"predecessors\":[{}],\"concurrent_pairs\":[{}],\"witness_paths\":[{}],\"diagnostics\":[{}],\"graph_acyclic\":{}}}",ev.len(),nodes.iter().map(|n|quote(n)).collect::<Vec<_>>().join(","),pred.join(","),conc.join(","),wit.join(","),ds.join(","),seen==ev.len())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classifies() {
        let r=analyze("{\"id\":\"a\",\"clock\":{\"x\":1}}\n{\"id\":\"b\",\"clock\":{\"x\":2}}\n{\"id\":\"c\",\"clock\":{\"y\":1}}\n{bad",4);
        assert!(r.contains("[\"a\",\"c\"]"));
        assert!(r.contains("malformed_json"));
    }

    #[test]
    fn independent_processes_do_not_regress_each_others_components() {
        let r = analyze(
            "{\"id\":\"a1\",\"node\":\"a\",\"clock\":{\"a\":1}}\n{\"id\":\"b1\",\"node\":\"b\",\"clock\":{\"b\":1}}\n{\"id\":\"a2\",\"node\":\"a\",\"clock\":{\"a\":2,\"b\":1}}\n",
            4,
        );
        assert!(!r.contains("inconsistent_clock"), "{r}");
    }
}
