use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Descriptor { pub package: String, pub messages: Vec<Message>, #[serde(default)] pub enums: Vec<Enum> }
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Message { pub name: String, #[serde(default)] pub fields: Vec<Field>, #[serde(default)] pub reserved_ranges: Vec<[u32; 2]> }
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Field { pub name: String, pub number: u32, pub wire_type: String, pub cardinality: String, #[serde(default)] pub oneof: Option<String> }
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Enum { pub name: String, #[serde(default)] pub values: BTreeMap<String, i32> }
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding { pub category: String, pub severity: String, pub path: String, pub code: String, pub message: String }
#[derive(Debug)] pub struct AnalyzeError(String);
impl fmt::Display for AnalyzeError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for AnalyzeError {}

pub fn parse_descriptor(input: &str) -> Result<Descriptor, AnalyzeError> {
    let d: Descriptor = serde_json::from_str(input).map_err(|e| AnalyzeError(e.to_string()))?;
    for m in &d.messages {
        let mut numbers = BTreeSet::new();
        for f in &m.fields {
            if f.name.is_empty() || !(1..=536_870_911).contains(&f.number) || (19_000..=19_999).contains(&f.number) || !numbers.insert(f.number) {
                return Err(AnalyzeError(format!("invalid or duplicate field in {}", m.name)));
            }
            if !["varint", "fixed64", "length_delimited", "fixed32"].contains(&f.wire_type.as_str()) || !["singular", "optional", "repeated", "required"].contains(&f.cardinality.as_str()) {
                return Err(AnalyzeError(format!("invalid wire_type or cardinality for {}.{}", m.name, f.name)));
            }
        }
        for [start, end] in &m.reserved_ranges { if start > end || *end > 536_870_911 { return Err(AnalyzeError(format!("invalid reserved range in {}", m.name))); } }
    }
    Ok(d)
}

pub fn analyze(base: &Descriptor, candidate: &Descriptor) -> Vec<Finding> {
    let mut out = Vec::new();
    if base.package != candidate.package { add(&mut out,"source","warning","package".into(),"package_move",format!("package changed from {} to {}",base.package,candidate.package)); }
    let old: BTreeMap<_,_> = base.messages.iter().map(|m|(m.name.as_str(),m)).collect();
    let new: BTreeMap<_,_> = candidate.messages.iter().map(|m|(m.name.as_str(),m)).collect();
    for (name, om) in &old {
        if let Some(nm)=new.get(name) { compare_message(om,nm,&mut out); }
        else if let Some(moved)=candidate.messages.iter().find(|m| m.name.rsplit('.').next()==name.rsplit('.').next()) {
            add(&mut out,"source","warning",format!("message.{name}"),"message_move",format!("message moved to {}",moved.name));
        } else { add(&mut out,"wire","breaking",format!("message.{name}"),"message_removed","message was removed".into()); }
    }
    for name in new.keys() { if !old.contains_key(name) && !base.messages.iter().any(|m|m.name.rsplit('.').next()==name.rsplit('.').next()) { add(&mut out,"source","info",format!("message.{name}"),"message_added","message was added".into()); } }
    let old_enums: BTreeMap<_,_> = base.enums.iter().map(|e|(e.name.as_str(),e)).collect();
    let new_enums: BTreeMap<_,_> = candidate.enums.iter().map(|e|(e.name.as_str(),e)).collect();
    for (name,e) in old_enums { if let Some(n)=new_enums.get(name) { for (v,num) in &e.values { if let Some(nn)=n.values.get(v) { if num!=nn { add(&mut out,"wire","breaking",format!("enum.{name}.{v}"),"enum_number_changed",format!("enum number changed from {num} to {nn}")); } } else { add(&mut out,"wire","breaking",format!("enum.{name}.{v}"),"enum_value_removed","enum value was removed".into()); } } } }
    out.sort_by(|a,b| (&a.path,&a.category,&a.code).cmp(&(&b.path,&b.category,&b.code))); out
}
fn compare_message(a:&Message,b:&Message,out:&mut Vec<Finding>) {
    let nf:BTreeMap<_,_>=b.fields.iter().map(|f|(f.number,f)).collect(); let of:BTreeMap<_,_>=a.fields.iter().map(|f|(f.number,f)).collect();
    for (num,f) in &of { let path=format!("message.{}.field.{}",a.name,f.name);
        if let Some(g)=nf.get(num) {
            if f.name!=g.name { add(out,"wire","breaking",format!("message.{}.field.{}",a.name,g.name),"field_number_reused",format!("field number {} was reassigned from {}",num,f.name)); }
            if f.wire_type!=g.wire_type { add(out,"wire","breaking",path.clone(),"wire_type_changed",format!("wire type changed from {} to {}",f.wire_type,g.wire_type)); }
            if f.cardinality!=g.cardinality { let required=f.cardinality=="required" || g.cardinality=="required"; add(out,if required{"wire"}else{"behavioral"},if required{"breaking"}else{"warning"},path.clone(),"cardinality_changed",format!("cardinality changed from {} to {}",f.cardinality,g.cardinality)); }
            if f.name!=g.name { add(out,"source","warning",path.clone(),"field_renamed",format!("field renamed to {}",g.name)); }
            if f.oneof!=g.oneof { add(out,"behavioral","warning",path,"oneof_changed","oneof membership changed".into()); }
        } else {
            let reserved=b.reserved_ranges.iter().any(|[s,e]|num>=s&&num<=e);
            add(out,"wire","breaking",path.clone(),"field_removed",if reserved{"field removed and number reserved"}else{"field removed without reserving its number"}.into());
        }
    }
    for (num,f) in &nf { if !of.contains_key(num) { let path=format!("message.{}.field.{}",b.name,f.name); if of.values().any(|old|old.name==f.name) { add(out,"wire","breaking",path,"field_number_reused",format!("field number {} was reassigned",num)); } else if f.cardinality=="required" { add(out,"wire","breaking",path,"required_field_added","adding a required field breaks compatibility".into()); } else { add(out,"wire","safe",path,"field_added","optional/repeated field addition is wire-compatible".into()); } } }
}
fn add(out:&mut Vec<Finding>,category:&str,severity:&str,path:String,code:&str,message:String) { out.push(Finding{category:category.into(),severity:severity.into(),path,code:code.into(),message}); }

#[cfg(test)] mod tests { use super::*; #[test] fn detects_number_reuse_and_safe_addition() { let a=parse_descriptor(r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"x","number":1,"wire_type":"varint","cardinality":"singular"}]}]}"#).unwrap(); let b=parse_descriptor(r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"y","number":1,"wire_type":"varint","cardinality":"singular"},{"name":"z","number":2,"wire_type":"varint","cardinality":"optional"}]}]}"#).unwrap(); let f=analyze(&a,&b); assert!(f.iter().any(|x|x.code=="field_number_reused")); assert!(f.iter().any(|x|x.code=="field_added")); } }
