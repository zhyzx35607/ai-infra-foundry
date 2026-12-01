use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DType { #[default] Fp16, Bf16, Fp32 }
impl DType { fn bytes(self) -> u64 { match self { Self::Fp16 | Self::Bf16 => 2, Self::Fp32 => 4 } } }

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Quantization { #[default] None, Int8, Int4 }
impl Quantization {
    fn bits(self, dtype: DType) -> u64 { match self { Self::None => dtype.bytes() * 8, Self::Int8 => 8, Self::Int4 => 4 } }
    fn quantized(self) -> bool { self != Self::None }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Model { pub layers: u64, pub query_heads: u64, pub kv_heads: u64, pub head_dim: u64 }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Parallelism { #[serde(default = "one")] pub tensor_parallel: u64, #[serde(default = "one")] pub pipeline_parallel: u64 }
fn one() -> u64 { 1 }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub model: Model,
    #[serde(default)] pub dtype: DType,
    #[serde(default)] pub quantization: Quantization,
    #[serde(default = "default_page")] pub page_tokens: u64,
    #[serde(default)] pub scale_bytes_per_group: u64,
    #[serde(default = "default_group")] pub quant_group_elements: u64,
    #[serde(default)] pub metadata_bytes_per_page: u64,
    #[serde(default)] pub parallelism: Parallelism,
    pub memory_budget_bytes: u64,
    #[serde(default)] pub reserved_memory_bytes: u64,
    #[serde(default)] pub fragmentation_fraction: Fraction,
    #[serde(default = "default_seq")] pub sequence_tokens: u64,
}
fn default_page() -> u64 { 16 }
fn default_group() -> u64 { 128 }
fn default_seq() -> u64 { 2048 }
impl Default for Parallelism { fn default() -> Self { Self { tensor_parallel: 1, pipeline_parallel: 1 } } }

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Fraction { Decimal(f64), Rational { numerator: u64, denominator: u64 } }
impl Default for Fraction { fn default() -> Self { Self::Decimal(0.0) } }

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub local_layers: u64, pub local_kv_heads: u64, pub bytes_per_token: u64,
    pub page_payload_bytes: u64, pub page_scale_bytes: u64, pub page_metadata_bytes: u64,
    pub page_bytes: u64, pub page_padding_bytes: u64, pub sequence_pages: u64,
    pub bytes_per_sequence: u64, pub usable_budget_bytes: u64, pub max_sequences: u64,
    pub max_tokens: u64, pub allocated_bytes: u64, pub reserved_memory_bytes: u64,
    pub fragmentation_reserve_bytes: u64, pub feasible: bool, pub diagnostics: Vec<String>,
}
#[derive(Debug)] pub enum PlannerError { Invalid(&'static str), Overflow }
impl fmt::Display for PlannerError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { match self { Self::Invalid(s) => write!(f,"invalid configuration: {s}"), Self::Overflow => write!(f,"byte calculation overflow") } } }
impl std::error::Error for PlannerError {}
fn mul(a:u64,b:u64)->Result<u64,PlannerError>{a.checked_mul(b).ok_or(PlannerError::Overflow)}
fn add(a:u64,b:u64)->Result<u64,PlannerError>{a.checked_add(b).ok_or(PlannerError::Overflow)}
fn div_ceil(a:u64,b:u64)->Result<u64,PlannerError>{add(a,b-1).map(|v|v/b)}
fn align(a:u64,b:u64)->Result<u64,PlannerError>{mul(div_ceil(a,b)?,b)}

fn fragmentation_reserve(remaining:u64, fraction:Fraction)->Result<u64,PlannerError>{
    match fraction {
        Fraction::Rational{numerator,denominator}=>{
            if denominator==0 || numerator>=denominator { return Err(PlannerError::Invalid("fragmentation fraction must be in [0, 1)")); }
            // Divide first to keep the intermediate product within u64.
            let whole=mul(remaining/denominator,numerator)?;
            let part=mul(remaining%denominator,numerator)?/denominator;
            add(whole,part)
        }
        Fraction::Decimal(value)=>{
            if !value.is_finite() || !(0.0..1.0).contains(&value) { return Err(PlannerError::Invalid("fragmentation_fraction must be in [0, 1)")); }
            // Convert common decimal configuration values to their shortest rational
            // form; reject excessive precision rather than silently losing reserve bytes.
            let text=value.to_string();
            let (numerator,denominator)=decimal_ratio(&text)?;
            if denominator==0 || numerator>=denominator { return Err(PlannerError::Invalid("fragmentation_fraction must be in [0, 1)")); }
            let whole=mul(remaining/denominator,numerator)?;
            let part=mul(remaining%denominator,numerator)?/denominator;
            add(whole,part)
        }
    }
}

fn decimal_ratio(text:&str)->Result<(u64,u64),PlannerError>{
    if text=="0" { return Ok((0,1)); }
    let mut parts=text.split('.');
    let whole=parts.next().ok_or(PlannerError::Invalid("invalid fragmentation fraction"))?;
    let fraction=parts.next().unwrap_or("");
    if parts.next().is_some() || whole!="0" || fraction.is_empty() || fraction.len()>18 || !fraction.bytes().all(|b|b.is_ascii_digit()) { return Err(PlannerError::Invalid("decimal fragmentation fraction needs at most 18 fractional digits; use numerator/denominator for more precision")); }
    let denominator=10_u64.checked_pow(u32::try_from(fraction.len()).map_err(|_|PlannerError::Overflow)?).ok_or(PlannerError::Overflow)?;
    let numerator=fraction.parse::<u64>().map_err(|_|PlannerError::Overflow)?;
    Ok((numerator,denominator))
}

/// Estimate the per-rank cache layout and capacity.
///
/// # Errors
///
/// Returns an error for invalid dimensions, divisibility, reserve fractions, or
/// arithmetic that cannot be represented as `u64` bytes.
pub fn estimate(c:&Config)->Result<Report,PlannerError>{
    let m=&c.model; let p=&c.parallelism;
    if [m.layers,m.query_heads,m.kv_heads,m.head_dim,c.page_tokens,c.memory_budget_bytes,c.sequence_tokens,p.tensor_parallel,p.pipeline_parallel].contains(&0) { return Err(PlannerError::Invalid("dimensions, page size, budgets, and parallel degrees must be positive")); }
    if !m.query_heads.is_multiple_of(m.kv_heads) { return Err(PlannerError::Invalid("query_heads must be divisible by kv_heads")); }
    if !m.layers.is_multiple_of(p.pipeline_parallel) || !m.kv_heads.is_multiple_of(p.tensor_parallel) { return Err(PlannerError::Invalid("layers and KV heads must divide evenly across parallel ranks")); }
    if c.quantization.quantized() && c.quant_group_elements==0 { return Err(PlannerError::Invalid("quant_group_elements must be positive")); }
    let local_layers=m.layers/p.pipeline_parallel; let local_heads=m.kv_heads/p.tensor_parallel;
    let per_token=mul(mul(mul(local_layers,local_heads)?,m.head_dim)?,2)?;
    let bits=c.quantization.bits(c.dtype);
    let total_elements=mul(2,mul(mul(local_layers,local_heads)?,mul(c.page_tokens,m.head_dim)?)?)?;
    let payload=div_ceil(mul(total_elements,bits)?,8)?;
    let groups=if c.quantization.quantized(){div_ceil(total_elements,c.quant_group_elements)?}else{0};
    let scale=mul(groups,c.scale_bytes_per_group)?;
    let raw=add(add(payload,scale)?,c.metadata_bytes_per_page)?;
    let page_bytes=align(raw,256)?;
    let seq_pages=div_ceil(c.sequence_tokens,c.page_tokens)?;
    let seq_bytes=mul(seq_pages,page_bytes)?;
    let remaining=c.memory_budget_bytes.saturating_sub(c.reserved_memory_bytes);
    let fragmentation=fragmentation_reserve(remaining,c.fragmentation_fraction)?;
    let usable=remaining.saturating_sub(fragmentation);
    let maxseq=usable/seq_bytes;
    let allocated=mul(maxseq,seq_bytes)?;
    let tokens=mul(maxseq,c.sequence_tokens)?;
    let mut diagnostics=Vec::new();
    if c.reserved_memory_bytes>c.memory_budget_bytes { diagnostics.push("reserved memory exceeds the total budget".to_owned()); }
    if maxseq==0 { diagnostics.push("budget cannot fit one sequence at the configured sequence length".to_owned()); }
    if !c.sequence_tokens.is_multiple_of(c.page_tokens) { diagnostics.push("last sequence page is partially used; page allocation includes its unused token slots".to_owned()); }
    if page_bytes>raw { diagnostics.push("page alignment adds internal padding".to_owned()); }
    Ok(Report{local_layers,local_kv_heads:local_heads,bytes_per_token:per_token,page_payload_bytes:payload,page_scale_bytes:scale,page_metadata_bytes:c.metadata_bytes_per_page,page_bytes,page_padding_bytes:page_bytes-raw,sequence_pages:seq_pages,bytes_per_sequence:seq_bytes,usable_budget_bytes:usable,max_sequences:maxseq,max_tokens:tokens,allocated_bytes:allocated,reserved_memory_bytes:c.reserved_memory_bytes,fragmentation_reserve_bytes:fragmentation,feasible:maxseq>0,diagnostics})
}

impl FromStr for Quantization { type Err=String; fn from_str(s:&str)->Result<Self,Self::Err>{ match s {"none"=>Ok(Self::None),"int8"=>Ok(Self::Int8),"int4"=>Ok(Self::Int4),_=>Err(format!("unknown quantization {s:?}"))} } }

#[cfg(test)] mod tests {
use super::*;
fn config()->Config { Config{model:Model{layers:32,query_heads:32,kv_heads:8,head_dim:128},dtype:DType::Fp16,quantization:Quantization::None,page_tokens:16,scale_bytes_per_group:0,quant_group_elements:128,metadata_bytes_per_page:0,parallelism:Parallelism::default(),memory_budget_bytes:1<<30,reserved_memory_bytes:0,fragmentation_fraction:Fraction::Decimal(0.),sequence_tokens:2048} }
#[test] fn grouped_query_parallel_and_page_arithmetic(){let mut c=config();c.parallelism.tensor_parallel=2;c.parallelism.pipeline_parallel=4;let r=estimate(&c).unwrap();assert_eq!(r.local_layers,8);assert_eq!(r.local_kv_heads,4);assert_eq!(r.page_payload_bytes,2*8*4*16*128*2);assert_eq!(r.page_padding_bytes,0);}
#[test] fn quantization_metadata_capacity_and_overflow(){let mut c=config();c.quantization=Quantization::Int4;c.scale_bytes_per_group=4;c.metadata_bytes_per_page=8;c.reserved_memory_bytes=1024;c.fragmentation_fraction=Fraction::Rational{numerator:1,denominator:10};let r=estimate(&c).unwrap();assert!(r.page_scale_bytes>0&&r.max_sequences>0);c.model.layers=u64::MAX;assert!(matches!(estimate(&c),Err(PlannerError::Overflow)));}
#[test] fn invalid_shapes_are_rejected(){let mut c=config();c.model.query_heads=31;assert!(estimate(&c).is_err());}
}
