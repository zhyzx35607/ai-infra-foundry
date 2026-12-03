use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Format { GnuLd, LlvmLld, Unknown }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic { pub line: usize, pub code: String, pub message: String }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Symbol { pub name: String, pub address: u64, pub size: u64, pub object: Option<String>, pub section: String, pub line: usize, pub discarded: bool }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Section { pub name: String, pub address: u64, pub size: u64, pub line: usize, pub symbols: Vec<Symbol>, pub unassigned_bytes: u64 }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report { pub format: Format, pub sections: Vec<Section>, pub symbols: Vec<Symbol>, pub diagnostics: Vec<Diagnostic>, pub total_bytes: u64, pub discarded_bytes: u64, pub duplicate_symbols: usize }

#[derive(Clone, Copy, Debug)]
pub struct Limits { pub max_bytes: usize, pub max_records: usize }
impl Default for Limits { fn default() -> Self { Self { max_bytes: 64 * 1024 * 1024, max_records: 2_000_000 } } }

#[derive(Clone)] struct RawSection { name: String, address: u64, size: u64, line: usize }
#[derive(Clone)] struct RawSymbol { name: String, address: u64, size: u64, object: Option<String>, line: usize, discarded: bool }

fn hex(s: &str) -> Option<u64> { let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?; u64::from_str_radix(s, 16).ok() }
fn is_object(s: &str) -> bool { s.ends_with(".o") || s.ends_with(".obj") || s.contains(".a(") || s.contains(".so") }

/// Parse GNU ld and LLVM lld GNU-compatible map output. Unknown non-empty records are retained as warnings.
pub fn parse(input: &str) -> Report { parse_with_limits(input, Limits::default()) }
pub fn parse_with_limits(input: &str, limits: Limits) -> Report {
    let mut diagnostics = Vec::new();
    if input.len() > limits.max_bytes {
        diagnostics.push(Diagnostic { line: 1, code: "input_too_large".into(), message: format!("input has {} bytes; limit is {}", input.len(), limits.max_bytes) });
        return Report { format: Format::Unknown, sections: vec![], symbols: vec![], diagnostics, total_bytes: 0, discarded_bytes: 0, duplicate_symbols: 0 };
    }
    let mut format = Format::Unknown;
    let mut in_map = false;
    let mut in_discarded = false;
    let mut raw_sections: Vec<RawSection> = Vec::new();
    let mut raw_symbols: Vec<RawSymbol> = Vec::new();
    let mut current_section: Option<usize> = None;
    let mut records = 0usize;
    for (idx, line) in input.lines().enumerate() {
        let number = idx + 1;
        let t = line.trim();
        if t.is_empty() { continue; }
        if t.contains("LLD ") || t.starts_with("# lld") { format = Format::LlvmLld; in_map = true; }
        if t.starts_with("# lld") || (format == Format::LlvmLld && t.contains("VMA") && t.contains("Symbol")) { continue; }
        if t == "Discarded input sections" { in_discarded = true; in_map = false; continue; }
        if t == "Linker script and memory map" { in_map = true; in_discarded = false; if format == Format::Unknown { format = Format::GnuLd; } continue; }
        if t.starts_with("Address") && t.contains("Size") && t.contains("Align") { if format == Format::Unknown { format = Format::GnuLd; } continue; }
        if !in_map && !in_discarded { continue; }
        let fields: Vec<&str> = t.split_whitespace().collect();
        let discarded = in_discarded;
        let parsed = if format == Format::LlvmLld && fields.len() >= 5 && hex(fields[0]).is_some() && hex(fields[1]).is_some() && hex(fields[2]).is_some() {
            let address=hex(fields[0]).unwrap(); let size=hex(fields[2]).unwrap();
            let out=fields.iter().position(|f| f.starts_with('.') && !f.contains(":("));
            if let Some(i)=out.filter(|i| *i>=4) {
                Some((true,fields[i].to_string(),address,size,None))
            } else if let Some(input)=fields.iter().find(|f| f.contains(":(")) {
                let object=input.split(":(").next().unwrap_or(input).to_string();
                let name=input.split_once("(:").map(|(_,tail)| tail.trim_end_matches(')').to_string()).unwrap_or_else(|| "<input-section>".to_string());
                Some((false,name,address,size,Some(object)))
            } else if let Some(name)=fields.iter().skip(4).find(|f| !f.contains(":(") && !f.starts_with("0x") && !f.starts_with('.')) {
                let object=fields.iter().find(|f| f.contains(":(")).map(|s|s.trim_end_matches(':').to_string());
                Some((false,(*name).to_string(),address,size,object))
            } else { None }
        } else if fields.len() >= 3 && (line.starts_with('.') || discarded) && fields[0].starts_with('.') && hex(fields[1]).is_some() && hex(fields[2]).is_some() {
            Some((true, fields[0].to_string(), hex(fields[1]).unwrap(), hex(fields[2]).unwrap(), None))
        } else if fields.len() >= 3 && fields[0].starts_with('.') && hex(fields[1]).is_some() && hex(fields[2]).is_some() {
            // GNU ld input-section contribution; model it as an attributed record when no symbols follow.
            Some((false, fields[0].to_string(), hex(fields[1]).unwrap(), hex(fields[2]).unwrap(), fields.get(3).map(|s| (*s).to_string())))
        } else if fields.len() >= 3 && fields[0].starts_with("0x") && hex(fields[0]).is_some() && hex(fields[1]).is_some() {
            // Symbol rows: address size name [object].
            let object = fields.iter().skip(3).find(|f| is_object(f)).map(|s| (*s).to_string());
            Some((false, fields[2].to_string(), hex(fields[0]).unwrap(), hex(fields[1]).unwrap(), object))
        } else { None };
        let Some((is_section, name, address, size, object)) = parsed else {
            // Linker script assignments and LOAD address annotations are not map records.
            if t.starts_with("LOAD ") || t.ends_with(':') || t.starts_with("0x") && t.contains(" = ") { continue; }
            diagnostics.push(Diagnostic { line: number, code: "unrecognized_record".into(), message: "unrecognized non-empty map record".into() });
            continue;
        };
        records += 1;
        if records > limits.max_records {
            diagnostics.push(Diagnostic { line: number, code: "record_limit".into(), message: format!("record count exceeds limit of {}", limits.max_records) });
            break;
        }
        if is_section {
            if discarded { raw_symbols.push(RawSymbol { name, address, size, object, line: number, discarded: true }); }
            else { raw_sections.push(RawSection { name, address, size, line: number }); current_section = Some(raw_sections.len() - 1); }
        } else {
            let section = if discarded { None } else { current_section.map(|i| raw_sections[i].name.clone()) };
            if discarded { raw_symbols.push(RawSymbol { name, address, size, object, line: number, discarded: true }); }
            else if section.is_some() { raw_symbols.push(RawSymbol { name, address, size, object, line: number, discarded: false }); }
            else { diagnostics.push(Diagnostic { line: number, code: "unassigned_symbol".into(), message: "symbol is outside an output section".into() }); }
        }
    }
    let mut sections: Vec<Section> = raw_sections.into_iter().map(|s| Section { name:s.name,address:s.address,size:s.size,line:s.line,symbols:vec![],unassigned_bytes:0 }).collect();
    let mut symbols = Vec::new();
    let mut discarded_bytes = 0u64;
    let contribution_objects: BTreeMap<u64, String> = raw_symbols.iter().filter(|s| !s.discarded && s.name.starts_with('.') ).filter_map(|s| s.object.clone().map(|o|(s.address,o))).collect();
    for raw in raw_symbols {
        if raw.discarded { discarded_bytes = discarded_bytes.saturating_add(raw.size); symbols.push(Symbol { name:raw.name,address:raw.address,size:raw.size,object:raw.object,section:"<discarded>".into(),line:raw.line,discarded:true }); continue; }
        let dest = sections.iter().enumerate().filter(|(_,s)| raw.address >= s.address && raw.address.saturating_sub(s.address) < s.size).min_by_key(|(_,s)| s.size).map(|(i,_)|i);
        let Some(i) = dest else { diagnostics.push(Diagnostic { line:raw.line,code:"unassigned_symbol".into(),message:format!("symbol {} does not fall within an output section",raw.name) }); symbols.push(Symbol { name:raw.name,address:raw.address,size:raw.size,object:raw.object,section:"<unassigned>".into(),line:raw.line,discarded:false }); continue; };
        let section_name = sections[i].name.clone();
        let object=raw.object.or_else(|| contribution_objects.get(&raw.address).cloned());
        let symbol = Symbol { name:raw.name,address:raw.address,size:raw.size,object,section:section_name,line:raw.line,discarded:false };
        sections[i].symbols.push(symbol.clone()); symbols.push(symbol);
    }
    let mut seen = BTreeSet::new(); let mut duplicate_symbols = 0;
    for symbol in &symbols { if !symbol.discarded && symbol.section != "<unassigned>" && !seen.insert((symbol.name.clone(),symbol.address)) { duplicate_symbols += 1; } }
    for section in &mut sections {
        let mut ranges: Vec<(u64,u64)> = section.symbols.iter().filter_map(|s| { let end=s.address.checked_add(s.size)?; Some((s.address.max(section.address),end.min(section.address.saturating_add(section.size)))) }).filter(|(a,b)| b>a).collect();
        ranges.sort_unstable(); let mut covered=0u64; let mut end=section.address;
        for (start,stop) in ranges { let start=start.max(end); if stop>start { covered=covered.saturating_add(stop-start); end=stop; } }
        section.unassigned_bytes=section.size.saturating_sub(covered);
        section.symbols.sort_by(|a,b| a.address.cmp(&b.address).then(a.name.cmp(&b.name)).then(a.line.cmp(&b.line)));
    }
    sections.sort_by(|a,b| a.address.cmp(&b.address).then(a.name.cmp(&b.name)).then(a.line.cmp(&b.line)));
    symbols.sort_by(|a,b| a.section.cmp(&b.section).then(a.address.cmp(&b.address)).then(a.name.cmp(&b.name)).then(a.line.cmp(&b.line)));
    let total_bytes=sections.iter().fold(0u64,|a,s|a.saturating_add(s.size));
    Report { format,sections,symbols,diagnostics,total_bytes,discarded_bytes,duplicate_symbols }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Growth { pub section: String, pub symbol: String, pub object: Option<String>, pub before: u64, pub after: u64, pub delta: i128 }
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Comparison { pub total_before: u64, pub total_after: u64, pub total_delta: i128, pub section_deltas: BTreeMap<String,i128>, pub top_growth: Vec<Growth> }
pub fn compare(before: &Report, after: &Report, limit: usize) -> Comparison {
    let totals = |r: &Report| { let mut m=BTreeMap::<String,u64>::new(); for s in &r.sections { *m.entry(s.name.clone()).or_default()=m.get(&s.name).copied().unwrap_or(0).saturating_add(s.size); } m };
    let a=totals(before); let b=totals(after); let keys:BTreeSet<_>=a.keys().chain(b.keys()).cloned().collect();
    let section_deltas=keys.iter().map(|k|(k.clone(),i128::from(*b.get(k).unwrap_or(&0))-i128::from(*a.get(k).unwrap_or(&0)))).collect();
    let sym_totals = |r: &Report| { let mut m=BTreeMap::<(String,String,Option<String>),u64>::new(); for s in &r.symbols { if !s.discarded && s.section!="<unassigned>" { let key=(s.section.clone(),s.name.clone(),s.object.clone()); *m.entry(key.clone()).or_default()=m.get(&key).copied().unwrap_or(0).saturating_add(s.size); } } m };
    let sa=sym_totals(before); let sb=sym_totals(after); let skeys:BTreeSet<_>=sa.keys().chain(sb.keys()).cloned().collect();
    let mut growth:Vec<_>=skeys.into_iter().map(|(section,symbol,object)| { let before=*sa.get(&(section.clone(),symbol.clone(),object.clone())).unwrap_or(&0); let after=*sb.get(&(section.clone(),symbol.clone(),object.clone())).unwrap_or(&0); Growth{section,symbol,object,before,after,delta:i128::from(after)-i128::from(before)} }).filter(|g|g.delta>0).collect();
    growth.sort_by(|a,b| b.delta.cmp(&a.delta).then(a.section.cmp(&b.section)).then(a.symbol.cmp(&b.symbol)).then(a.object.cmp(&b.object))); growth.truncate(limit);
    Comparison { total_before:before.total_bytes,total_after:after.total_bytes,total_delta:i128::from(after.total_bytes)-i128::from(before.total_bytes),section_deltas,top_growth:growth }
}
