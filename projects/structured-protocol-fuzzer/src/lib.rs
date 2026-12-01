use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Expr {
    Literal { value: String },
    Sequence { items: Vec<Expr> },
    Choice { choices: Vec<Expr> },
    Repeat { item: Box<Expr>, min: usize, max: usize },
    Field { name: String, values: Vec<String>, optional: bool },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Transition {
    pub request: String,
    pub response: String,
    pub next: String,
    #[serde(default)]
    pub requires: BTreeMap<String, String>,
    #[serde(default)]
    pub sets: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Grammar {
    pub version: u32,
    pub initial: String,
    pub rules: BTreeMap<String, Expr>,
    pub transitions: BTreeMap<String, Vec<Transition>>,
}

#[derive(Debug)]
pub struct Error(pub String);
impl fmt::Display for Error { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for Error {}

#[derive(Clone)]
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self { Self(seed.max(1)) }
    pub fn next_u64(&mut self) -> u64 { let mut x=self.0; x^=x<<13; x^=x>>7; x^=x<<17; self.0=x; x }
    fn index(&mut self, n: usize) -> usize { if n == 0 { 0 } else { (self.next_u64() as usize) % n } }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message { pub transition: String, pub request: String, pub expected_response: String }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Sequence { pub grammar_version: u32, pub seed: u64, pub messages: Vec<Message> }

impl Grammar {
    pub fn parse(data: &str) -> Result<Self, Error> {
        let grammar: Self = serde_json::from_str(data).map_err(|e| Error(e.to_string()))?;
        if grammar.version != 1 { return Err(Error(format!("unsupported grammar version {}", grammar.version))); }
        if !grammar.transitions.contains_key(&grammar.initial) { return Err(Error("initial state has no transitions".into())); }
        for (state, transitions) in &grammar.transitions {
            for transition in transitions {
                if !grammar.rules.contains_key(&transition.request) { return Err(Error(format!("state '{state}' references unknown rule '{}'", transition.request))); }
                if !grammar.transitions.contains_key(&transition.next) { return Err(Error(format!("transition references unknown state '{}'", transition.next))); }
            }
        }
        Ok(grammar)
    }

    pub fn generate(&self, seed: u64, steps: usize, max_bytes: usize) -> Result<Sequence, Error> {
        let mut rng=Rng::new(seed); let mut state=self.initial.clone(); let mut context=BTreeMap::new(); let mut messages=Vec::new();
        for _ in 0..steps {
            let available:Vec<_>=self.transitions[&state].iter().filter(|t|t.requires.iter().all(|(k,v)|context.get(k)==Some(v))).collect();
            if available.is_empty() { break; }
            let t=available[rng.index(available.len())]; let request=self.render(&self.rules[&t.request],&mut rng,0,24,max_bytes,&context)?;
            if messages.iter().map(|m:&Message|m.request.len()).sum::<usize>()+request.len()>max_bytes { break; }
            messages.push(Message{transition:t.request.clone(),request,expected_response:t.response.clone()}); context.extend(t.sets.clone()); state=t.next.clone();
        }
        Ok(Sequence{grammar_version:self.version,seed,messages})
    }

    fn render(&self, expr:&Expr, rng:&mut Rng, depth:usize, max_depth:usize, max_bytes:usize, context:&BTreeMap<String,String>)->Result<String,Error> {
        if depth>max_depth { return Err(Error("grammar depth limit exceeded".into())); }
        let result=match expr {
            Expr::Literal{value}=>value.clone(),
            Expr::Sequence{items}=>{let mut s=String::new(); for item in items {s.push_str(&self.render(item,rng,depth+1,max_depth,max_bytes,context)?);} s},
            Expr::Choice{choices}=>{if choices.is_empty(){return Err(Error("empty choice".into()));} self.render(&choices[rng.index(choices.len())],rng,depth+1,max_depth,max_bytes,context)?},
            Expr::Repeat{item,min,max}=>{if min>max || *max>1024{return Err(Error("invalid repeat bounds".into()));} let n=min+rng.index(max-min+1); let mut s=String::new(); for _ in 0..n {s.push_str(&self.render(item,rng,depth+1,max_depth,max_bytes,context)?);} s},
            Expr::Field{name,values,optional}=>{if *optional && rng.index(2)==0 {String::new()} else if let Some(v)=context.get(name) {v.clone()} else if values.is_empty() {return Err(Error(format!("field '{name}' has no values")));} else {values[rng.index(values.len())].clone()}},
        };
        if result.len()>max_bytes { return Err(Error("message byte limit exceeded".into())); } Ok(result)
    }

    pub fn mutate(&self, sequence:&Sequence, seed:u64, max_bytes:usize)->Sequence {
        let mut out=sequence.clone(); if out.messages.is_empty(){return out;} let mut rng=Rng::new(seed); let index=rng.index(out.messages.len());
        match rng.index(4) {
            0=>{out.messages[index].request.clear();},
            1=>{out.messages[index].request.push('\u{0}');},
            2=>{let response=out.messages[index].expected_response.clone(); out.messages[index].expected_response=format!("{response}{response}");},
            _=>{out.messages.swap(index,0);},
        }
        let mut total=0; out.messages.retain(|m|{if total+m.request.len()>max_bytes {false} else {total+=m.request.len();true}}); out.seed=seed; out
    }
}

pub fn minimize<F:FnMut(&Sequence)->bool>(sequence:&Sequence, mut fails:F)->Sequence {
    let mut current=sequence.clone(); let mut granularity=2;
    while !current.messages.is_empty() {
        let chunk=current.messages.len().div_ceil(granularity); let mut reduced=false;
        for start in (0..current.messages.len()).step_by(chunk.max(1)) {let end=(start+chunk).min(current.messages.len()); let mut candidate=current.clone(); candidate.messages.drain(start..end); if fails(&candidate){current=candidate;granularity=granularity.saturating_sub(1).max(2);reduced=true;break;}}
        if !reduced {if granularity>=current.messages.len(){break;}granularity=(granularity*2).min(current.messages.len());}
    }
    for i in 0..current.messages.len() {let original=current.messages[i].request.clone(); if original.is_empty(){continue;} current.messages[i].request.clear(); if !fails(&current){current.messages[i].request=original;}}
    current
}

#[cfg(test)]
mod tests {
    use super::*;
    const GRAMMAR: &str = include_str!("../fixtures/protocol.json");

    #[test]
    fn generation_is_seeded_and_state_constrained() {
        let grammar=Grammar::parse(GRAMMAR).unwrap();
        let first=grammar.generate(77,8,1024).unwrap();
        assert_eq!(first,grammar.generate(77,8,1024).unwrap());
        assert_eq!(first.messages.first().unwrap().transition,"hello");
        assert!(first.messages.iter().skip(1).all(|m|m.transition!="hello"));
    }

    #[test]
    fn minimizer_removes_irrelevant_protocol_steps() {
        let grammar=Grammar::parse(GRAMMAR).unwrap();
        let sequence=grammar.generate(77,8,1024).unwrap();
        let reduced=minimize(&sequence,|candidate|candidate.messages.iter().any(|m|m.transition=="ping"));
        assert_eq!(reduced.messages.len(),1);
        assert_eq!(reduced.messages[0].transition,"ping");
    }
}
