use serde::Serialize;
use std::collections::HashMap;

const MAX_SECTIONS: usize = 65_536;
const MAX_SYMBOLS: usize = 1_000_000;
const MAX_RELOCS: usize = 2_000_000;

#[derive(Clone, Copy)] enum Endian { Little, Big }
impl Endian {
    fn u16(self, b: &[u8]) -> u16 { match self { Self::Little => u16::from_le_bytes([b[0], b[1]]), Self::Big => u16::from_be_bytes([b[0], b[1]]) } }
    fn u32(self, b: &[u8]) -> u32 { let a=[b[0],b[1],b[2],b[3]]; match self { Self::Little => u32::from_le_bytes(a), Self::Big => u32::from_be_bytes(a) } }
    fn u64(self, b: &[u8]) -> u64 { let a=[b[0],b[1],b[2],b[3],b[4],b[5],b[6],b[7]]; match self { Self::Little => u64::from_le_bytes(a), Self::Big => u64::from_be_bytes(a) } }
}
fn range(data: &[u8], off: u64, len: u64) -> Option<&[u8]> { let start=usize::try_from(off).ok()?; let n=usize::try_from(len).ok()?; data.get(start..start.checked_add(n)?) }
#[derive(Serialize)] pub struct Diagnostic { pub code: &'static str, pub message: String, pub section: Option<usize>, pub offset: Option<u64> }
#[derive(Serialize)] pub struct Section { pub index: usize, pub name: String, pub section_type: u32, pub offset: u64, pub size: u64 }
#[derive(Serialize)] pub struct Symbol { pub table_section: usize, pub index: usize, pub name: String, pub value: u64, pub size: u64, pub binding: u8, pub symbol_type: u8, pub section_index: u16 }
#[derive(Serialize)] pub struct Relocation { pub section: usize, pub offset: u64, pub relocation_type: u32, pub symbol_index: usize, pub symbol: Option<String>, pub resolved: bool, pub architecture: String, pub kind: String }
#[derive(Serialize)] pub struct Report { pub class: String, pub endian: String, pub machine: u16, pub sections: Vec<Section>, pub symbols: Vec<Symbol>, pub relocations: Vec<Relocation>, pub diagnostics: Vec<Diagnostic> }
fn diag(out: &mut Vec<Diagnostic>, code: &'static str, message: impl Into<String>, section: Option<usize>, offset: Option<u64>) { out.push(Diagnostic{code,message:message.into(),section,offset}); }
fn cstr(data: &[u8], off: usize) -> String { let Some(t)=data.get(off..) else{return String::new()}; let end=t.iter().position(|x| *x==0).unwrap_or(t.len()); String::from_utf8_lossy(&t[..end]).into_owned() }
#[derive(Clone)] struct Sh { name:u32, typ:u32, off:u64, size:u64, link:u32, entsize:u64 }

pub fn inspect(data: &[u8]) -> Report {
    let mut diagnostics=Vec::new();
    let empty=||Report{class:"unknown".into(),endian:"unknown".into(),machine:0,sections:vec![],symbols:vec![],relocations:vec![],diagnostics:vec![]};
    if data.len()<4 { diag(&mut diagnostics,"truncated_header","ELF identification is truncated",None,Some(data.len() as u64)); let mut r=empty();r.diagnostics=diagnostics;return r; }
    if &data[..4]!=b"\x7fELF" { diag(&mut diagnostics,"invalid_magic","input is not an ELF file",None,None); let mut r=empty(); r.diagnostics=diagnostics; return r; }
    if data.len()<16 {diag(&mut diagnostics,"truncated_header","ELF identification is truncated",None,Some(data.len() as u64));let mut r=empty();r.diagnostics=diagnostics;return r;}
    let class=data[4]; let endian=match data[5]{1=>Endian::Little,2=>Endian::Big,_=>{diag(&mut diagnostics,"invalid_encoding","unsupported ELF byte order",None,Some(5)); let mut r=empty();r.diagnostics=diagnostics;return r}};
    if !matches!(class,1|2) {diag(&mut diagnostics,"invalid_class","unsupported ELF class",None,Some(4));let mut r=empty();r.diagnostics=diagnostics;return r;}
    let is64=class==2; let hdr=if is64{64}else{52};
    if data.len()<hdr {diag(&mut diagnostics,"truncated_header","ELF header is truncated",None,Some(data.len() as u64));let mut r=empty();r.class=if is64{"ELF64"}else{"ELF32"}.into();r.diagnostics=diagnostics;return r;}
    let u16at=|o:usize|endian.u16(&data[o..o+2]); let machine=u16at(18);
    let (shoff,shentsize,shnum,shstrndx)=if is64{(endian.u64(&data[40..48]),u16at(58),u16at(60),u16at(62))}else{(u64::from(endian.u32(&data[32..36])),u16at(46),u16at(48),u16at(50))};
    let minsh=if is64{64}else{40};
    if shnum as usize > MAX_SECTIONS || (shentsize as usize) < minsh || (shnum > 0 && range(data,shoff,u64::from(shentsize)*u64::from(shnum)).is_none()) {
        diag(&mut diagnostics,"invalid_section_table","section table is out of range or has invalid dimensions",None,Some(shoff));let mut r=empty();r.class=if is64{"ELF64"}else{"ELF32"}.into();r.endian=if matches!(endian,Endian::Little){"little"}else{"big"}.into();r.machine=machine;r.diagnostics=diagnostics;return r;
    }
    let mut raw=Vec::new();
    for i in 0..shnum as usize { let o=shoff as usize+i*shentsize as usize; let b=&data[o..o+shentsize as usize]; let (name,typ,off,size,link,ent)=if is64{(endian.u32(&b[0..4]),endian.u32(&b[4..8]),endian.u64(&b[24..32]),endian.u64(&b[32..40]),endian.u32(&b[40..44]),endian.u64(&b[56..64]))}else{(endian.u32(&b[0..4]),endian.u32(&b[4..8]),u64::from(endian.u32(&b[16..20])),u64::from(endian.u32(&b[20..24])),endian.u32(&b[24..28]),u64::from(endian.u32(&b[36..40])))}; raw.push(Sh{name,typ,off,size,link,entsize:ent}); }
    let strings=raw.get(shstrndx as usize).and_then(|s|range(data,s.off,s.size)).unwrap_or(&[]);
    if shstrndx as usize>=raw.len() {diag(&mut diagnostics,"invalid_string_table_index","section-name string table index is invalid",None,None);}
    let mut sections=Vec::new();
    for (i,s) in raw.iter().enumerate(){if s.typ!=8&&range(data,s.off,s.size).is_none(){diag(&mut diagnostics,"section_out_of_range","section data exceeds file bounds",Some(i),Some(s.off));} sections.push(Section{index:i,name:cstr(strings,s.name as usize),section_type:s.typ,offset:s.off,size:s.size});}
    let mut symbols=Vec::new(); let mut sym_lookup:HashMap<(usize,usize),String>=HashMap::new();
    for (ti,t) in raw.iter().enumerate().filter(|(_,s)|s.typ==2||s.typ==11){let min=if is64{24}else{16}; if t.entsize<min as u64||t.entsize==0||t.size%t.entsize!=0||t.size/t.entsize>MAX_SYMBOLS as u64 {diag(&mut diagnostics,"invalid_symbol_table","symbol table entry size or count is invalid",Some(ti),Some(t.off));continue;} let Some(bytes)=range(data,t.off,t.size) else {diag(&mut diagnostics,"symbol_table_out_of_range","symbol table exceeds file bounds",Some(ti),Some(t.off));continue}; let Some(strsec)=raw.get(t.link as usize) else {diag(&mut diagnostics,"invalid_symbol_string_index","symbol table links to an invalid string table",Some(ti),None);continue}; let Some(names)=range(data,strsec.off,strsec.size) else {diag(&mut diagnostics,"symbol_string_table_out_of_range","symbol names exceed file bounds",Some(t.link as usize),Some(strsec.off));continue};
        for (si,b) in bytes.chunks_exact(t.entsize as usize).enumerate(){let (no,info,shndx,value,size)=if is64{(endian.u32(&b[0..4]),b[4],endian.u16(&b[6..8]),endian.u64(&b[8..16]),endian.u64(&b[16..24]))}else{(endian.u32(&b[0..4]),b[12],endian.u16(&b[14..16]),u64::from(endian.u32(&b[4..8])),u64::from(endian.u32(&b[8..12])))};let name=cstr(names,no as usize);sym_lookup.insert((ti,si),name.clone());symbols.push(Symbol{table_section:ti,index:si,name,value,size,binding:info>>4,symbol_type:info&15,section_index:shndx});}
    }
    let mut relocations=Vec::new();
    for (ri,rel) in raw.iter().enumerate().filter(|(_,s)|s.typ==4||s.typ==9){let min=if is64{if rel.typ==4{24}else{16}}else if rel.typ==4{12}else{8}; if rel.entsize<min||rel.entsize==0||rel.size%rel.entsize!=0||rel.size/rel.entsize>MAX_RELOCS as u64 {diag(&mut diagnostics,"invalid_relocation_table","relocation entry size or count is invalid",Some(ri),Some(rel.off));continue;} let Some(bytes)=range(data,rel.off,rel.size)else{diag(&mut diagnostics,"relocation_table_out_of_range","relocation table exceeds file bounds",Some(ri),Some(rel.off));continue};let symtab=rel.link as usize;
        for b in bytes.chunks_exact(rel.entsize as usize){let (off,info)=if is64{(endian.u64(&b[0..8]),endian.u64(&b[8..16]))}else{(u64::from(endian.u32(&b[0..4])),u64::from(endian.u32(&b[4..8])))};let (si,ty)=if is64{((info>>32) as usize,info as u32)}else{((info>>8) as usize,(info&255)as u32)}; let name=sym_lookup.get(&(symtab,si)).cloned(); if name.is_none(){diag(&mut diagnostics,"unresolved_symbol","relocation references a missing symbol",Some(ri),Some(off));}else if name.as_deref()==Some(""){diag(&mut diagnostics,"unresolved_symbol","relocation references an unnamed symbol",Some(ri),Some(off));}
            let (arch,kind)=reloc_kind(machine,ty);if kind=="unknown"{diag(&mut diagnostics,"unsupported_relocation","relocation type is not in the supported initial set",Some(ri),Some(off));} relocations.push(Relocation{section:ri,offset:off,relocation_type:ty,symbol_index:si,symbol:name.clone(),resolved:name.as_ref().is_some_and(|x|!x.is_empty()),architecture:arch.into(),kind:kind.into()}); }
    }
    let mut spans:Vec<(u64,u64,usize)>=raw.iter().enumerate().filter(|(_,s)|s.typ!=8&&s.size>0).filter_map(|(i,s)|s.off.checked_add(s.size).map(|end|(s.off,end,i))).collect(); spans.sort_unstable(); for w in spans.windows(2){if w[1].0<w[0].1{diag(&mut diagnostics,"overlapping_sections",format!("sections {} and {} overlap",w[0].2,w[1].2),Some(w[1].2),Some(w[1].0));}}
    Report{class:if is64{"ELF64"}else{"ELF32"}.into(),endian:if matches!(endian,Endian::Little){"little"}else{"big"}.into(),machine,sections,symbols,relocations,diagnostics}
}
fn reloc_kind(machine:u16,ty:u32)->(&'static str,&'static str){match (machine,ty){(3,1)=> ("x86","R_386_32"),(3,2)=>("x86","R_386_PC32"),(3,6)=>("x86","R_386_GLOB_DAT"),(3,7)=>("x86","R_386_JUMP_SLOT"),(62,1)=>("x86_64","R_X86_64_64"),(62,2)=>("x86_64","R_X86_64_PC32"),(62,4)=>("x86_64","R_X86_64_PLT32"),(62,6)=>("x86_64","R_X86_64_GLOB_DAT"),(62,7)=>("x86_64","R_X86_64_JUMP_SLOT"),(62,8)=>("x86_64","R_X86_64_RELATIVE"),(183,257)=>("aarch64","R_AARCH64_ABS64"),(183,258)=>("aarch64","R_AARCH64_ABS32"),(183,260)=>("aarch64","R_AARCH64_PREL64"),(183,1025)=>("aarch64","R_AARCH64_GLOB_DAT"),(183,1026)=>("aarch64","R_AARCH64_JUMP_SLOT"),_=> ("unknown","unknown")}}

#[cfg(test)] mod tests { use super::*; #[test] fn truncated_input_fails_bounded_and_structured(){let r=inspect(b"\x7fELF\x02\x01");assert_eq!(r.diagnostics[0].code,"truncated_header");} #[test] fn invalid_magic_is_diagnostic(){assert_eq!(inspect(b"hello").diagnostics[0].code,"invalid_magic");} }
