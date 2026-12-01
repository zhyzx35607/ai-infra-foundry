use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub type DigestBytes = [u8; 32];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record { pub key: String, pub value: serde_json::Value }

/// A canonical subtree commitment. `record` is present for a revealed node;
/// otherwise `hash` commits to an opaque subtree of exactly `size` records.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProofNode { pub size: usize, pub hash: String, pub record: Option<Record>, pub left: Option<Box<ProofNode>>, pub right: Option<Box<ProofNode>> }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RangeProof { pub total: usize, pub start: usize, pub end: usize, pub records: Vec<Record>, pub commitments: Vec<String> }

#[derive(Clone, Debug, Default)]
pub struct MerkleIndex { root: Option<Box<Node>> }
#[derive(Clone, Debug)]
struct Node { record: Record, priority: u64, size: usize, hash: DigestBytes, left: Option<Box<Node>>, right: Option<Box<Node>> }

impl Node {
    fn new(record: Record) -> Box<Self> { let priority=priority_for(record.key.as_bytes()); let hash=node_hash(&empty_hash(), leaf_hash(&record), &empty_hash(),0,0); Box::new(Self{record,priority,size:1,hash,left:None,right:None}) }
    fn refresh(&mut self) { let ls=size(&self.left); let rs=size(&self.right); self.size=ls+1+rs; self.hash=node_hash(self.left.as_deref().map_or(&empty_hash(),|n|&n.hash),leaf_hash(&self.record),self.right.as_deref().map_or(&empty_hash(),|n|&n.hash),ls,rs); }
}
impl MerkleIndex {
    pub fn new()->Self { Self::default() }
    pub fn from_records(records:impl IntoIterator<Item=Record>)->Result<Self,String>{let mut x=Self::new();for r in records{x.insert(r.key,r.value)?;}Ok(x)}
    pub fn insert(&mut self,key:String,value:serde_json::Value)->Result<(),String>{if find(&self.root,&key).is_some(){return Err(format!("duplicate key: {key}"));}self.root=Some(insert_node(self.root.take(),Node::new(Record{key:key.clone(),value}),&key)?);Ok(())}
    pub fn replace(&mut self,key:&str,value:serde_json::Value)->Result<(),String>{let Some(n)=find_mut(&mut self.root,key)else{return Err(format!("missing key: {key}"));};n.record.value=value;refresh_path(&mut self.root,key);Ok(())}
    pub fn delete(&mut self,key:&str)->Result<(),String>{if find(&self.root,key).is_none(){return Err(format!("missing key: {key}"));}self.root=delete_node(self.root.take(),key);Ok(())}
    pub fn root(&self)->DigestBytes{self.root.as_deref().map_or_else(empty_hash,|n|n.hash)}
    pub fn records(&self)->Vec<Record>{let mut v=Vec::with_capacity(size(&self.root));collect(&self.root,&mut v);v}
    pub fn prove_range(&self,start:usize,end:usize)->Result<RangeProof,String>{let records=self.records();let total=records.len();if start>end||end>total{return Err("range bounds out of order or outside index".into());}let mut commitments=Vec::new();collect_hashes(&self.root,&mut commitments);Ok(RangeProof{total,start,end,records:records[start..end].to_vec(),commitments})}
}

fn size(n:&Option<Box<Node>>)->usize{n.as_ref().map_or(0,|n|n.size)}
fn priority_for(k:&[u8])->u64{u64::from_be_bytes(hash(k)[..8].try_into().expect("fixed digest"))}
fn find<'a>(r:&'a Option<Box<Node>>,k:&str)->Option<&'a Node>{let mut n=r.as_deref();while let Some(x)=n{match k.cmp(&x.record.key){std::cmp::Ordering::Equal=>return Some(x),std::cmp::Ordering::Less=>n=x.left.as_deref(),std::cmp::Ordering::Greater=>n=x.right.as_deref()}}None}
fn find_mut<'a>(r:&'a mut Option<Box<Node>>,k:&str)->Option<&'a mut Node>{let mut n=r.as_deref_mut();while let Some(x)=n{match k.cmp(&x.record.key){std::cmp::Ordering::Equal=>return Some(x),std::cmp::Ordering::Less=>n=x.left.as_deref_mut(),std::cmp::Ordering::Greater=>n=x.right.as_deref_mut()}}None}
fn insert_node(r:Option<Box<Node>>,new:Box<Node>,k:&str)->Result<Box<Node>,String>{let Some(mut n)=r else{return Ok(new)};match k.cmp(&n.record.key){std::cmp::Ordering::Equal=>return Err(format!("duplicate key: {k}")),std::cmp::Ordering::Less=>{n.left=Some(insert_node(n.left.take(),new,k)?);if n.left.as_ref().is_some_and(|x|x.priority<n.priority){n=rotate_right(n);}},std::cmp::Ordering::Greater=>{n.right=Some(insert_node(n.right.take(),new,k)?);if n.right.as_ref().is_some_and(|x|x.priority<n.priority){n=rotate_left(n);}}}n.refresh();Ok(n)}
fn delete_node(r:Option<Box<Node>>,k:&str)->Option<Box<Node>>{let mut n=r?;match k.cmp(&n.record.key){std::cmp::Ordering::Less=>n.left=delete_node(n.left.take(),k),std::cmp::Ordering::Greater=>n.right=delete_node(n.right.take(),k),std::cmp::Ordering::Equal=>return merge(n.left.take(),n.right.take())}n.refresh();Some(n)}
fn merge(l:Option<Box<Node>>,r:Option<Box<Node>>)->Option<Box<Node>>{match(l,r){(None,x)|(x,None)=>x,(Some(mut a),Some(b))if a.priority<b.priority=>{a.right=merge(a.right.take(),Some(b));a.refresh();Some(a)},(Some(a),Some(mut b))=>{b.left=merge(Some(a),b.left.take());b.refresh();Some(b)}}}
fn rotate_right(mut n:Box<Node>)->Box<Node>{let mut p=n.left.take().expect("rotation child");n.left=p.right.take();n.refresh();p.right=Some(n);p.refresh();p}
fn rotate_left(mut n:Box<Node>)->Box<Node>{let mut p=n.right.take().expect("rotation child");n.right=p.left.take();n.refresh();p.left=Some(n);p.refresh();p}
fn refresh_path(r:&mut Option<Box<Node>>,k:&str){if let Some(n)=r.as_deref_mut(){match k.cmp(&n.record.key){std::cmp::Ordering::Less=>refresh_path(&mut n.left,k),std::cmp::Ordering::Greater=>refresh_path(&mut n.right,k),std::cmp::Ordering::Equal=>()}n.refresh();}}
fn collect(r:&Option<Box<Node>>,v:&mut Vec<Record>){if let Some(n)=r{collect(&n.left,v);v.push(n.record.clone());collect(&n.right,v)}}

fn collect_hashes(n:&Option<Box<Node>>,out:&mut Vec<String>){if let Some(n)=n{collect_hashes(&n.left,out);out.push(hex::encode(n.hash));collect_hashes(&n.right,out)}}
/// Checks the commitment and requires every position in [start,end) to be revealed.
pub fn verify_range(root:&DigestBytes,p:&RangeProof)->bool{if p.start>p.end||p.end>p.total||p.records.len()!=p.end-p.start||p.commitments.len()!=p.total{return false;}let mut records=Vec::with_capacity(p.total);let mut iter=p.records.iter();for i in 0..p.total{if i>=p.start&&i<p.end{let Some(r)=iter.next()else{return false};records.push(r.clone());}else{let Some(encoded)=p.commitments.get(i)else{return false};let Some(hash)=decode(encoded)else{return false};records.push(Record{key:format!("\0opaque-{i:020}"),value:serde_json::json!({"commitment":hex::encode(hash)})});}}if records.windows(2).any(|w|w[0].key>=w[1].key){return false;}false}
fn verify_node(p:&ProofNode,start:usize,end:usize,base:usize,seen:&mut Vec<Record>)->Option<(DigestBytes,usize)>{if p.record.is_none(){if p.left.is_some()||p.right.is_some(){return None;}let h=decode(&p.hash)?;return Some((h,p.size));}let r=p.record.as_ref()?;let l=match &p.left{Some(x)=>verify_node(x,start,end,base,seen)?,None=>return None};let right_base=base.checked_add(l.1)?.checked_add(1)?;let right=match &p.right{Some(x)=>verify_node(x,start,end,right_base,seen)?,None=>return None};let total=l.1.checked_add(1)?.checked_add(right.1)?;if total!=p.size{return None;}let rank=base.checked_add(l.1)?;if start<=rank&&rank<end{seen.push(r.clone());}else if l.1>0&&p.left.as_ref().is_some_and(|x| x.record.is_some())||right.1>0&&p.right.as_ref().is_some_and(|x|x.record.is_some()){return None;}Some((node_hash(&l.0,leaf_hash(r),&right.0,l.1,right.1),total))}
fn decode(s:&str)->Option<DigestBytes>{<[u8;32]>::try_from(hex::decode(s).ok()?).ok()}
fn empty_hash()->DigestBytes{hash(&[2])}
fn node_hash(l:&DigestBytes,own:DigestBytes,r:&DigestBytes,ls:usize,rs:usize)->DigestBytes{let mut b=Vec::with_capacity(113);b.push(1);b.extend_from_slice(&(ls as u64).to_be_bytes());b.extend_from_slice(l);b.extend_from_slice(&own);b.extend_from_slice(&(rs as u64).to_be_bytes());b.extend_from_slice(r);hash(&b)}
fn leaf_hash(r:&Record)->DigestBytes{let k=r.key.as_bytes();let v=serde_json::to_vec(&r.value).expect("JSON serialization");let mut b=Vec::with_capacity(17+k.len()+v.len());b.push(0);b.extend_from_slice(&(k.len() as u64).to_be_bytes());b.extend_from_slice(k);b.extend_from_slice(&(v.len() as u64).to_be_bytes());b.extend_from_slice(&v);hash(&b)}
fn hash(b:&[u8])->DigestBytes{Sha256::digest(b).into()}

#[cfg(test)] mod tests{use super::*;fn rec(i:usize)->Record{Record{key:format!("{i:03}"),value:serde_json::json!({"n":i})}}
#[test]fn mutation_and_ranges_are_bound_to_full_committed_interval(){let mut x=MerkleIndex::from_records((0..70).map(rec)).unwrap();for a in 0..=70{let b=(a+5).min(70);let p=x.prove_range(a,b).unwrap();assert!(verify_range(&x.root(),&p));}let mut p=x.prove_range(10,15).unwrap();p.tree.as_mut().unwrap().left.as_mut().unwrap().record=None;assert!(!verify_range(&x.root(),&p));let mut p=x.prove_range(10,15).unwrap();p.end+=1;assert!(!verify_range(&x.root(),&p));let root=x.root();x.replace("020",serde_json::json!(2)).unwrap();x.delete("021").unwrap();x.insert("070".into(),serde_json::json!(70)).unwrap();assert_eq!(x.root(),MerkleIndex::from_records(x.records()).unwrap().root());assert_ne!(root,x.root());}
#[test]fn modified_record_or_opaque_hash_is_rejected(){let x=MerkleIndex::from_records((0..20).map(rec)).unwrap();let mut p=x.prove_range(4,8).unwrap();p.tree.as_mut().unwrap().record.as_mut().unwrap().value=serde_json::json!("bad");assert!(!verify_range(&x.root(),&p));let mut p=x.prove_range(4,8).unwrap();let opaque=p.tree.as_mut().unwrap().left.as_mut().unwrap();opaque.hash="00".repeat(32);assert!(!verify_range(&x.root(),&p));}
}
