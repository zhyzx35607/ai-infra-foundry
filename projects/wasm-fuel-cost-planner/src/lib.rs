use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct Profile {
    pub opcode_costs: BTreeMap<String, u64>,
    pub host_import_costs: BTreeMap<String, u64>,
    pub unknown_opcode_cost: u64,
    pub loop_iterations: u64,
    pub budget: u64,
}
#[derive(Debug)]
pub struct Function {
    pub index: u32,
    pub instruction_count: u64,
    pub estimated_fuel: u64,
    pub contains_loop: bool,
}
#[derive(Debug)]
pub struct Report {
    pub imported_functions: u32,
    pub functions: Vec<Function>,
    pub instruction_count: u64,
    pub estimated_fuel: u64,
    pub budget: u64,
    pub headroom: i128,
    pub within_budget: bool,
    pub dominant_cost: String,
    pub unknown_opcodes: u64,
}
impl Profile {
    pub fn parse(s: &str) -> Result<Self, String> {
        fn num(s: &str, k: &str) -> Result<u64, String> {
            let key = format!("\"{k}\"");
            let tail = s.split_once(&key).ok_or_else(|| format!("missing {k}"))?.1;
            let v = tail
                .split_once(':')
                .ok_or("invalid profile")?
                .1
                .trim_start();
            let d: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
            d.parse().map_err(|_| format!("invalid {k}"))
        }
        fn map(s: &str, k: &str) -> Result<BTreeMap<String, u64>, String> {
            let key = format!("\"{k}\"");
            let tail = s.split_once(&key).ok_or_else(|| format!("missing {k}"))?.1;
            let body = tail
                .split_once('{')
                .ok_or("invalid map")?
                .1
                .split_once('}')
                .ok_or("invalid map")?
                .0;
            let mut out = BTreeMap::new();
            for pair in body.split(',').filter(|x| !x.trim().is_empty()) {
                let (a, b) = pair.split_once(':').ok_or("invalid map entry")?;
                out.insert(
                    a.trim().trim_matches('"').to_string(),
                    b.trim().parse().map_err(|_| "invalid map value")?,
                );
            }
            Ok(out)
        }
        Ok(Self {
            opcode_costs: map(s, "opcode_costs")?,
            host_import_costs: map(s, "host_import_costs")?,
            unknown_opcode_cost: num(s, "unknown_opcode_cost")?,
            loop_iterations: num(s, "loop_iterations")?,
            budget: num(s, "budget")?,
        })
    }
}
impl Report {
    pub fn json(&self) -> String {
        let fs=self.functions.iter().map(|f|format!("{{\"index\":{},\"instruction_count\":{},\"estimated_fuel\":{},\"contains_loop\":{}}}",f.index,f.instruction_count,f.estimated_fuel,f.contains_loop)).collect::<Vec<_>>().join(",");
        format!("{{\"imported_functions\":{},\"functions\":[{}],\"instruction_count\":{},\"estimated_fuel\":{},\"budget\":{},\"headroom\":{},\"within_budget\":{},\"dominant_cost\":\"{}\",\"unknown_opcodes\":{}}}",self.imported_functions,fs,self.instruction_count,self.estimated_fuel,self.budget,self.headroom,self.within_budget,self.dominant_cost,self.unknown_opcodes)
    }
}
struct R<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> R<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let x = *self.b.get(self.p).ok_or("truncated input")?;
        self.p += 1;
        Ok(x)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let e = self.p.checked_add(n).ok_or("length overflow")?;
        let x = self.b.get(self.p..e).ok_or("section exceeds input")?;
        self.p = e;
        Ok(x)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let mut v = 0;
        for i in 0..5 {
            let x = self.byte()?;
            if i == 4 && x & 0xf0 != 0 {
                return Err("u32 leb overflow".into());
            }
            v |= u32::from(x & 127) << (7 * i);
            if x & 128 == 0 {
                return Ok(v);
            }
        }
        Err("unterminated leb".into())
    }
    fn done(&self) -> bool {
        self.p == self.b.len()
    }
}
fn name(r: &mut R<'_>) -> Result<String, String> {
    let n = r.u32()? as usize;
    String::from_utf8(r.take(n)?.to_vec()).map_err(|_| "invalid utf-8 name".into())
}
fn scan(code: &[u8], profile: &Profile) -> Result<(u64, u64, bool, u64), String> {
    let mut r = R { b: code, p: 0 };
    let (mut count, mut cost, mut depth, mut lp, mut unknown) = (0u64, 0u64, 0i32, false, 0u64);
    while !r.done() {
        let op = r.byte()?;
        count += 1;
        let key = format!("0x{op:02x}");
        let c = profile.opcode_costs.get(&key).copied().unwrap_or_else(|| {
            unknown += 1;
            profile.unknown_opcode_cost
        });
        cost = cost.checked_add(c).ok_or("cost overflow")?;
        match op {
            2..=4 => {
                let t = r.byte()?;
                if t & 0x80 != 0 {
                    while r.byte()? & 128 != 0 {}
                }
                depth += 1;
                if op == 3 {
                    lp = true
                }
            }
            5 => {}
            11 => {
                depth -= 1;
                if depth == 0 && r.done() {
                    break;
                }
                if depth < 0 {
                    return Err("unexpected end opcode".into());
                }
            }
            12 | 13 | 16 | 32..=36 | 210 => {
                r.u32()?;
            }
            14 => {
                let n = r.u32()?;
                for _ in 0..=n {
                    r.u32()?;
                }
            }
            17 => {
                r.u32()?;
                r.byte()?;
            }
            40..=62 => {
                r.u32()?;
                r.u32()?;
            }
            63 | 64 => {
                r.byte()?;
            }
            65 => while r.byte()? & 128 != 0 {},
            66 => {
                for _ in 0..10 {
                    if r.byte()? & 128 == 0 {
                        break;
                    }
                }
            }
            67 => {
                r.take(4)?;
            }
            68 => {
                r.take(8)?;
            }
            0 | 1 | 15 | 26 | 27 | 69..=196 => {}
            _ => return Err(format!("unsupported opcode 0x{op:02x}")),
        }
    }
    if depth != 0 {
        return Err("missing function end".into());
    }
    if lp {
        cost = cost
            .checked_mul(profile.loop_iterations.max(1))
            .ok_or("cost overflow")?
    }
    Ok((count, cost, lp, unknown))
}
pub fn estimate(data: &[u8], p: &Profile) -> Result<Report, String> {
    if data.len() > 16 * 1024 * 1024 {
        return Err("module exceeds 16 MiB limit".into());
    }
    let mut r = R { b: data, p: 0 };
    if r.take(8)? != b"\0asm\x01\0\0\0" {
        return Err("bad wasm magic or version".into());
    }
    let mut sec: [Option<&[u8]>; 13] = [None; 13];
    let mut last = 0;
    while !r.done() {
        let id = r.byte()?;
        let n = r.u32()? as usize;
        let b = r.take(n)?;
        if id > 12 {
            return Err("unknown section".into());
        }
        if id != 0 {
            if id <= last {
                return Err("section order".into());
            }
            last = id;
            sec[id as usize] = Some(b)
        }
    }
    let mut imports = Vec::new();
    if let Some(b) = sec[2] {
        let mut x = R { b, p: 0 };
        let n = x.u32()?;
        if n > 100000 {
            return Err("import limit".into());
        }
        for _ in 0..n {
            let m = name(&mut x)?;
            let f = name(&mut x)?;
            let k = x.byte()?;
            if k == 0 {
                let _ = x.u32()?;
                imports.push(format!("{m}.{f}"))
            } else {
                return Err("only function imports are supported".into());
            }
        }
    }
    let mut funcs = Vec::new();
    let mut total = 0;
    let mut fuel = 0;
    let mut unknown = 0;
    let mut dominant = String::from("instructions");
    let mut host = 0u64;
    for import in &imports {
        let c = *p
            .host_import_costs
            .get(import)
            .unwrap_or(&p.unknown_opcode_cost);
        host = host.checked_add(c).ok_or("cost overflow")?
    }
    if let Some(b) = sec[10] {
        let mut x = R { b, p: 0 };
        let n = x.u32()?;
        for i in 0..n {
            let len = x.u32()? as usize;
            let body = x.take(len)?;
            let mut q = R { b: body, p: 0 };
            let groups = q.u32()?;
            for _ in 0..groups {
                q.u32()?;
                q.byte()?;
            }
            let (c, f, l, u) = scan(&body[q.p..], p)?;
            total += c;
            fuel += f;
            unknown += u;
            funcs.push(Function {
                index: imports.len() as u32 + i,
                instruction_count: c,
                estimated_fuel: f,
                contains_loop: l,
            });
        }
    }
    fuel = fuel.checked_add(host).ok_or("cost overflow")?;
    if host > 0 {
        dominant = "host_imports".into()
    }
    let head = p.budget as i128 - fuel as i128;
    Ok(Report {
        imported_functions: imports.len() as u32,
        functions: funcs,
        instruction_count: total,
        estimated_fuel: fuel,
        budget: p.budget,
        headroom: head,
        within_budget: head >= 0,
        dominant_cost: dominant,
        unknown_opcodes: unknown,
    })
}
