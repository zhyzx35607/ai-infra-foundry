use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule { pub target_delta: f64, pub target_epsilon: Option<f64>, pub releases: Vec<Release> }
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release { pub id: String, pub count: u32, pub adjacency: Adjacency, pub mechanism: Mechanism }
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum Adjacency { AddRemove, ReplaceOne }
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag="type", rename_all="snake_case", deny_unknown_fields)]
pub enum Mechanism { Gaussian { sigma: f64, sampling_rate: Option<f64> }, RandomizedResponse { epsilon: f64 } }
#[derive(Debug, Clone, Serialize)]
pub struct Report { pub method: &'static str, pub target_delta: f64, pub target_epsilon: Option<f64>, pub total_epsilon: f64, pub feasible: bool, pub releases: Vec<ReleaseBound>, pub dominant: Vec<String>, pub diagnostics: Vec<String> }
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseBound { pub id:String, pub count:u32, pub epsilon:f64, pub cumulative_epsilon:f64 }
#[derive(Debug)]
pub enum Error { Invalid(String), Json(serde_json::Error) }
impl fmt::Display for Error { fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result { match self { Self::Invalid(s)=>write!(f,"{s}"),Self::Json(e)=>write!(f,"{e}") } } }
impl std::error::Error for Error {}
impl From<serde_json::Error> for Error { fn from(e:serde_json::Error)->Self{Self::Json(e)} }

fn validate(s:&Schedule)->Result<(),Error>{
 if !s.target_delta.is_finite() || !(0.0..1.0).contains(&s.target_delta) {return Err(Error::Invalid("target_delta must be finite and in (0,1)".into()))}
 if s.releases.is_empty() || s.releases.len()>10000 {return Err(Error::Invalid("releases must contain 1..=10000 entries".into()))}
 if s.target_epsilon.is_some_and(|x|!x.is_finite()||x<=0.0){return Err(Error::Invalid("target_epsilon must be finite and positive".into()))}
 for r in &s.releases { if r.id.is_empty()||r.id.len()>128||r.count==0||r.count>1_000_000{return Err(Error::Invalid("release id/count out of bounds".into()))} match r.mechanism { Mechanism::Gaussian{sigma,sampling_rate}=>{if !sigma.is_finite()||sigma<=0.0{return Err(Error::Invalid(format!("{}: sigma must be positive",r.id)))}
 if sampling_rate.is_some_and(|q|!q.is_finite()||q<=0.0||q>1.0){return Err(Error::Invalid(format!("{}: sampling_rate must be in (0,1]",r.id)))}} Mechanism::RandomizedResponse{epsilon}=>if !epsilon.is_finite()||epsilon<0.0{return Err(Error::Invalid(format!("{}: epsilon must be nonnegative",r.id)))}} } Ok(())
}
fn one(r:&Release,order:f64)->f64 { match r.mechanism { Mechanism::Gaussian{sigma,sampling_rate}=>{let sens=match r.adjacency{Adjacency::AddRemove=>1.0,Adjacency::ReplaceOne=>2.0}; let a=order*sens*sens/(2.0*sigma*sigma); let q=sampling_rate.unwrap_or(1.0); if q==1.0 {a} else {((1.0-q)+q*a.exp()).ln()/ (order-1.0)}}, Mechanism::RandomizedResponse{epsilon}=>epsilon } }
pub fn compose(s:&Schedule, method:&str)->Result<Report,Error>{ validate(s)?; if method!="basic"&&method!="renyi" {return Err(Error::Invalid("method must be basic or renyi".into()))} let mut parts=Vec::new(); let mut total=0.0; let order=16.0;
 for r in &s.releases { let eps=if method=="basic" {match r.mechanism {Mechanism::Gaussian{sigma,..}=>{let d=if matches!(r.adjacency,Adjacency::ReplaceOne){2.0}else{1.0}; d/sigma*(2.0*(1.25/s.target_delta).ln()).sqrt()},Mechanism::RandomizedResponse{epsilon}=>epsilon}} else {let rho=one(r,order); (r.count as f64)*rho+ s.target_delta.ln()/(order-1.0) }; let e=eps*r.count as f64; total+=e; parts.push(ReleaseBound{id:r.id.clone(),count:r.count,epsilon:e,cumulative_epsilon:total}); }
 let mut ranked=parts.clone(); ranked.sort_by(|a,b|b.epsilon.total_cmp(&a.epsilon).then_with(||a.id.cmp(&b.id))); let dominant=ranked.into_iter().take(3).map(|x|x.id).collect(); let feasible=s.target_epsilon.is_none_or(|t|total<=t); let diagnostics=if feasible{Vec::new()}else{vec![format!("total epsilon {:.6} exceeds target {:.6}",total,s.target_epsilon.unwrap())]}; Ok(Report{method:if method=="basic"{"basic_sequential"}else{"renyi_order_16"},target_delta:s.target_delta,target_epsilon:s.target_epsilon,total_epsilon:total,feasible,releases:parts,dominant,diagnostics}) }
pub fn parse(input:&str)->Result<Schedule,Error>{let s:Schedule=serde_json::from_str(input)?; validate(&s)?; Ok(s)}

#[cfg(test)] mod tests { use super::*; #[test] fn hand_composition_and_monotonic(){let s=parse(r#"{"target_delta":0.00001,"target_epsilon":1.0,"releases":[{"id":"g","count":2,"adjacency":"add_remove","mechanism":{"type":"gaussian","sigma":10.0}},{"id":"rr","count":3,"adjacency":"replace_one","mechanism":{"type":"randomized_response","epsilon":0.1}}]}"#).unwrap(); let b=compose(&s,"basic").unwrap(); assert!((b.total_epsilon-(2.0*(2.0*(1.25/0.00001_f64).ln()).sqrt()/10.0+0.3)).abs()<1e-12); assert!(b.releases.windows(2).all(|w|w[1].cumulative_epsilon>=w[0].cumulative_epsilon)); let r=compose(&s,"renyi").unwrap(); assert!(r.total_epsilon.is_finite()); } }
