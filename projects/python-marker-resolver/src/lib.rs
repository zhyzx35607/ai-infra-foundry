//! Deterministic resolver for a deliberately bounded PEP 508 marker language.
//!
//! Grammar supports `and`, `or`, parentheses and comparisons between a known
//! marker variable and a quoted string using `== != < <= > >= in not in`. `and`
//! binds more tightly than `or`. Version variables compare numeric dot-separated
//! components; all other variables compare lexically. `extra` is evaluated once
//! for each requested extra, or as the empty string when a requirement declares
//! no extras. Unknown variables and malformed expressions are diagnostics.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Environment {
    pub python_version: String,
    #[serde(default)]
    pub python_full_version: String,
    pub implementation_name: String,
    pub sys_platform: String,
    pub platform_system: String,
    pub platform_machine: String,
    #[serde(default)]
    pub os_name: String,
}

impl Environment {
    fn value<'a>(&'a self, name: &str, extra: &'a str) -> Option<&'a str> {
        match name {
            "python_version" => Some(&self.python_version),
            "python_full_version" => Some(if self.python_full_version.is_empty() { &self.python_version } else { &self.python_full_version }),
            "implementation_name" => Some(&self.implementation_name),
            "sys_platform" => Some(&self.sys_platform),
            "platform_system" => Some(&self.platform_system),
            "platform_machine" => Some(&self.platform_machine),
            "os_name" => Some(if self.os_name.is_empty() { if self.sys_platform == "win32" { "nt" } else { "posix" } } else { &self.os_name }),
            "extra" => Some(extra),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Expr { Compare(String, Op, String), And(Box<Expr>, Box<Expr>), Or(Box<Expr>, Box<Expr>) }
#[derive(Debug, Clone, Copy, PartialEq)]
enum Op { Eq, Ne, Lt, Le, Gt, Ge, In, NotIn }
#[derive(Debug, Clone, PartialEq)]
enum Token { Word(String), String(String), Eq, Ne, Lt, Le, Gt, Ge, LParen, RParen }

fn lex(input: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = input.chars().collect(); let mut i=0; let mut out=Vec::new();
    while i<chars.len() {
        if chars[i].is_whitespace() { i+=1; continue; }
        if chars[i]=='(' { out.push(Token::LParen); i+=1; continue; }
        if chars[i]==')' { out.push(Token::RParen); i+=1; continue; }
        if chars[i]=='\'' || chars[i]=='"' { let q=chars[i]; i+=1; let start=i; while i<chars.len() && chars[i]!=q { if chars[i]=='\\' { return Err("string escapes are outside the supported marker subset".into()); } i+=1; } if i==chars.len() { return Err("unterminated string literal".into()); } out.push(Token::String(chars[start..i].iter().collect())); i+=1; continue; }
        let op=match (chars[i],chars.get(i+1).copied()) { ('=',Some('='))=>Some((Token::Eq,2)), ('!',Some('='))=>Some((Token::Ne,2)), ('<',Some('='))=>Some((Token::Le,2)), ('>',Some('='))=>Some((Token::Ge,2)), ('<',_)=>Some((Token::Lt,1)), ('>',_)=>Some((Token::Gt,1)), _=>None };
        if let Some((t,n))=op { out.push(t); i+=n; continue; }
        let start=i; while i<chars.len() && !chars[i].is_whitespace() && !"()=!<>\'\"".contains(chars[i]) { i+=1; }
        if start==i { return Err(format!("unexpected character '{}'", chars[i])); }
        out.push(Token::Word(chars[start..i].iter().collect()));
    }
    Ok(out)
}
struct Parser { t: Vec<Token>, i: usize }
impl Parser {
    fn peek(&self)->Option<&Token>{self.t.get(self.i)} fn take(&mut self)->Option<Token>{let x=self.t.get(self.i).cloned(); self.i+=usize::from(x.is_some()); x}
    fn word(&self,s:&str)->bool{matches!(self.peek(),Some(Token::Word(w)) if w==s)}
    fn parse_or(&mut self)->Result<Expr,String>{let mut e=self.parse_and()?; while self.word("or"){self.take(); e=Expr::Or(Box::new(e),Box::new(self.parse_and()?));} Ok(e)}
    fn parse_and(&mut self)->Result<Expr,String>{let mut e=self.parse_atom()?; while self.word("and"){self.take(); e=Expr::And(Box::new(e),Box::new(self.parse_atom()?));} Ok(e)}
    fn parse_atom(&mut self)->Result<Expr,String>{if self.take()==Some(Token::LParen){let e=self.parse_or()?; if self.take()!=Some(Token::RParen){return Err("expected ')'".into());} return Ok(e)} else {self.i-=usize::from(self.i>0)}
        let var=match self.take(){Some(Token::Word(w)) if w!="and"&&w!="or"=>w,_=>return Err("expected marker variable".into())};
        let op=match self.take(){Some(Token::Eq)=>Op::Eq,Some(Token::Ne)=>Op::Ne,Some(Token::Lt)=>Op::Lt,Some(Token::Le)=>Op::Le,Some(Token::Gt)=>Op::Gt,Some(Token::Ge)=>Op::Ge,Some(Token::Word(w)) if w=="in"=>Op::In,Some(Token::Word(w)) if w=="not"=>{if self.take()!=Some(Token::Word("in".into())){return Err("expected 'in' after 'not'".into());} Op::NotIn},_=>return Err("expected comparison operator".into())};
        let value=match self.take(){Some(Token::String(s))|Some(Token::Word(s))=>s,_=>return Err("expected comparison value".into())}; Ok(Expr::Compare(var,op,value))
    }
}
pub fn parse_marker(s:&str)->Result<(),String>{ let t=lex(s)?; if t.is_empty(){return Err("empty marker expression".into())} let mut p=Parser{t,i:0}; p.parse_or()?; if p.peek().is_some(){return Err("unexpected trailing marker tokens".into())} Ok(()) }
fn version_tuple(s:&str)->Option<Vec<u64>>{s.split('.').map(|p|p.parse::<u64>().ok()).collect()}
fn compare(lhs:&str,op:Op,rhs:&str,version:bool)->bool{let order=if version {match(version_tuple(lhs),version_tuple(rhs)){(Some(mut a),Some(mut b))=>{while a.len()<b.len(){a.push(0)} while b.len()<a.len(){b.push(0)} a.cmp(&b)},_=>return false}}else{lhs.cmp(rhs)}; match op{Op::Eq=>order.is_eq(),Op::Ne=>order.is_ne(),Op::Lt=>order.is_lt(),Op::Le=>!order.is_gt(),Op::Gt=>order.is_gt(),Op::Ge=>!order.is_lt(),Op::In=>rhs.contains(lhs),Op::NotIn=>!rhs.contains(lhs)}}
fn evaluate(e:&Expr,env:&Environment,extra:&str)->Result<bool,String>{match e{Expr::And(a,b)=>Ok(evaluate(a,env,extra)?&&evaluate(b,env,extra)?),Expr::Or(a,b)=>Ok(evaluate(a,env,extra)?||evaluate(b,env,extra)?),Expr::Compare(v,o,r)=>{let l=env.value(v,extra).ok_or_else(||format!("unknown marker variable '{v}'"))?; Ok(compare(l,*o,r,matches!(v.as_str(),"python_version"|"python_full_version")))}}}
pub fn evaluate_marker(s:&str,env:&Environment,extra:&str)->Result<bool,String>{let t=lex(s)?; if t.is_empty(){return Err("empty marker expression".into())} let mut p=Parser{t,i:0}; let e=p.parse_or()?; if p.peek().is_some(){return Err("unexpected trailing marker tokens".into())} evaluate(&e,env,extra)}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Requirement { pub name:String, #[serde(default)] pub extras:Vec<String>, #[serde(default)] pub marker:Option<String>, #[serde(default)] pub dependencies:Vec<Requirement> }
#[derive(Debug, Clone, Serialize)]
pub struct RequirementResult { pub name:String, pub extras:Vec<String>, pub active:bool, pub reason:String, pub path:Vec<String>, pub diagnostic:Option<String> }
#[derive(Debug, Clone, Serialize)]
pub struct Resolution { pub environment:Environment, pub roots:Vec<RequirementResult>, pub active:Vec<RequirementResult>, pub inactive:Vec<RequirementResult>, pub diagnostics:Vec<String> }

pub fn resolve(roots:&[Requirement],env:&Environment)->Resolution{
    let active=Vec::new();let inactive=Vec::new();let diagnostics=Vec::new();
    struct Acc { active:Vec<RequirementResult>, inactive:Vec<RequirementResult>, diagnostics:Vec<String> }
    fn visit(r:&Requirement,env:&Environment,path:&[String],inherited:&BTreeSet<String>,stack:&mut Vec<String>,acc:&mut Acc){
        let mut extras:BTreeSet<String>=r.extras.iter().cloned().collect();extras.extend(inherited.iter().cloned());
        if stack.contains(&r.name){let cycle=format!("dependency cycle: {} -> {}",stack.join(" -> "),r.name);acc.diagnostics.push(cycle.clone());return}
        let mut p=path.to_vec();p.push(r.name.clone());
        let checks:Vec<(String,bool)>=if let Some(m)=&r.marker {let candidates:Vec<String>=if extras.is_empty(){vec![String::new()]}else{extras.iter().cloned().collect()};candidates.into_iter().map(|x|evaluate_marker(m,env,&x).map(|ok|(x,ok))).collect::<Result<Vec<_>,_>>().unwrap_or_else(|e|{acc.diagnostics.push(format!("{}: {e}",r.name));vec![(String::new(),false)]})}else{vec![(String::new(),true)]};
        let ok=checks.iter().any(|(_,b)|*b);let result=RequirementResult{name:r.name.clone(),extras:extras.iter().cloned().collect(),active:ok,reason:if r.marker.is_some(){format!("marker evaluated {}",if ok{"true"}else{"false"})}else{"no marker".into()},path:p.clone(),diagnostic:None};
        if ok{acc.active.push(result.clone());stack.push(r.name.clone());for d in &r.dependencies{visit(d,env,&p,&extras,stack,acc)}stack.pop();}else{acc.inactive.push(result)}
    }
    let mut acc=Acc{active,inactive,diagnostics};
    for r in roots{visit(r,env,&[],&BTreeSet::new(),&mut Vec::new(),&mut acc)}
    acc.active.sort_by(|a,b|(&a.name,&a.path,&a.extras).cmp(&(&b.name,&b.path,&b.extras)));acc.inactive.sort_by(|a,b|(&a.name,&a.path,&a.extras).cmp(&(&b.name,&b.path,&b.extras)));acc.diagnostics.sort();acc.diagnostics.dedup();
    let roots_out=acc.active.iter().filter(|r|r.path.len()==1).cloned().collect();Resolution{environment:env.clone(),roots:roots_out,active:acc.active,inactive:acc.inactive,diagnostics:acc.diagnostics}
}

pub fn matrix(reqs:&[Requirement],envs:&BTreeMap<String,Environment>)->BTreeMap<String,Resolution>{envs.iter().map(|(k,v)|(k.clone(),resolve(reqs,v))).collect()}
