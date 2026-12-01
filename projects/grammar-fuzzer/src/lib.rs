use serde::Deserialize;
use std::{collections::{BTreeSet, HashSet}, fmt};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Expr {
    Terminal { value: String },
    Sequence { items: Vec<Expr> },
    Alternative { choices: Vec<Expr> },
    Repeat { item: Box<Expr>, min: usize, max: usize },
    Ref { name: String },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Grammar { pub start: String, pub rules: std::collections::BTreeMap<String, Expr> }

#[derive(Debug)]
pub struct Error(pub String);
impl fmt::Display for Error { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for Error {}

#[derive(Clone)]
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self { Self(seed.max(1)) }
    pub fn next_u64(&mut self) -> u64 { let mut x=self.0; x^=x<<13; x^=x>>7; x^=x<<17; self.0=x; x }
    fn range(&mut self, n: usize) -> usize { if n==0 {0} else {(self.next_u64() as usize)%n} }
}

impl Grammar {
    pub fn parse(input: &str) -> Result<Self, Error> {
        let g: Grammar=serde_json::from_str(input).map_err(|e|Error(e.to_string()))?;
        if !g.rules.contains_key(&g.start) { return Err(Error(format!("missing start rule '{}'",g.start))); }
        fn refs(e:&Expr, out:&mut Vec<String>) { match e { Expr::Ref{name}=>out.push(name.clone()), Expr::Sequence{items}|Expr::Alternative{choices:items}=>for x in items {refs(x,out)}, Expr::Repeat{item,..}=>refs(item,out), Expr::Terminal{..}=>{} } }
        for (name,e) in &g.rules { let mut rs=Vec::new(); refs(e,&mut rs); for r in rs {if !g.rules.contains_key(&r) {return Err(Error(format!("rule '{name}' references unknown rule '{r}'")));}} }
        Ok(g)
    }
    pub fn generate(&self, seed:u64, max_depth:usize, max_bytes:usize)->Result<String,Error> {
        fn emit(g:&Grammar,e:&Expr,r:&mut Rng,depth:usize,depth_limit:usize,byte_limit:usize,out:&mut String)->Result<(),Error> {
            if out.len()>byte_limit {return Err(Error("output limit exceeded".into()));}
            match e {
                Expr::Terminal{value}=>out.push_str(value),
                Expr::Sequence{items}=>for x in items {emit(g,x,r,depth,depth_limit,byte_limit,out)?},
                Expr::Alternative{choices}=>{if choices.is_empty(){return Err(Error("alternative has no choices".into()));} emit(g,&choices[r.range(choices.len())],r,depth,depth_limit,byte_limit,out)?},
                Expr::Repeat{item,min,max}=>{if min>max{return Err(Error("repeat min exceeds max".into()));} let n=min+r.range(max-min+1); for _ in 0..n {emit(g,item,r,depth,depth_limit,byte_limit,out)?}},
                Expr::Ref{name}=>{if depth>=depth_limit { return Err(Error("recursion depth exceeded".into()));} emit(g,g.rules.get(name).ok_or_else(||Error(format!("unknown rule '{name}'")))?,r,depth+1,depth_limit,byte_limit,out)?},
            }
            if out.len()>byte_limit {return Err(Error("output limit exceeded".into()));} Ok(())
        }
        let mut rng=Rng::new(seed); let mut out=String::new(); emit(self,self.rules.get(&self.start).unwrap(),&mut rng,0,max_depth,max_bytes,&mut out)?; Ok(out)
    }
    pub fn mutate(&self, input:&str, seed:u64, max_depth:usize, max_bytes:usize)->String {
        let mut rng=Rng::new(seed); let mut out=String::new(); let rules:Vec<_>=self.rules.values().collect();
        if rules.is_empty(){return input.to_string()}
        let candidate=self.generate(seed,max_depth,max_bytes).unwrap_or_default();
        let cut=rng.range(input.len()+1).min(input.len()); let cut=if input.is_char_boundary(cut){cut}else{0};
        let suffix_start=rng.range(candidate.len()+1); let suffix_start=if candidate.is_char_boundary(suffix_start){suffix_start}else{0};
        out.push_str(&input[..cut]); out.push_str(&candidate[suffix_start..]); out.truncate(max_bytes); out
    }
}

#[derive(Default, Clone)]
pub struct Corpus { pub entries:Vec<Entry>, seen:HashSet<String>, coverage:BTreeSet<u64> }
#[derive(Clone)] pub struct Entry { pub input:String, pub coverage:BTreeSet<u64>, pub executions:u64 }
impl Corpus {
    pub fn schedule(&mut self, input:String, coverage:BTreeSet<u64>)->bool {
        if !self.seen.insert(input.clone()){return false}
        let novel=coverage.difference(&self.coverage).count(); self.coverage.extend(coverage.iter().copied());
        if self.entries.is_empty() || novel>0 {self.entries.push(Entry{input,coverage,executions:0}); true} else {false}
    }
    pub fn pick(&mut self, rng:&mut Rng)->Option<String> { if self.entries.is_empty(){return None} let i=rng.range(self.entries.len()); self.entries[i].executions+=1; Some(self.entries[i].input.clone()) }
    pub fn coverage_count(&self)->usize{self.coverage.len()}
}

pub fn minimize<F>(input:&str, mut still_fails:F)->String where F:FnMut(&str)->bool {
    let mut current=input.to_string(); let mut granularity=2;
    while current.len()>=2 { let chunk=current.len().div_ceil(granularity); let mut reduced=false; for start in (0..current.len()).step_by(chunk.max(1)) { let end=(start+chunk).min(current.len()); if !current.is_char_boundary(start)||!current.is_char_boundary(end){continue} let mut candidate=current.clone(); candidate.replace_range(start..end,""); if still_fails(&candidate){current=candidate; granularity=granularity.saturating_sub(1).max(2); reduced=true; break} } if !reduced {if granularity>=current.len(){break} granularity=(granularity*2).min(current.len());} }
    current
}

#[cfg(test)] mod tests {
    use super::*;
    const G:&str=r#"{"start":"root","rules":{"root":{"type":"sequence","items":[{"type":"terminal","value":"["},{"type":"repeat","item":{"type":"ref","name":"digit"},"min":1,"max":3},{"type":"terminal","value":"]"}]},"digit":{"type":"alternative","choices":[{"type":"terminal","value":"0"},{"type":"terminal","value":"1"}]}}}"#;
    #[test] fn seeded_generation_and_limits(){let g=Grammar::parse(G).unwrap();assert_eq!(g.generate(7,8,20).unwrap(),g.generate(7,8,20).unwrap());assert!(g.generate(7,8,2).is_err());}
    #[test] fn coverage_scheduling_and_minimization(){let mut c=Corpus::default();assert!(c.schedule("a".into(),[1].into()));assert!(!c.schedule("b".into(),[1].into()));assert_eq!(c.coverage_count(),1);assert_eq!(minimize("abcde",|s|s.contains('e')),"e");}
}
