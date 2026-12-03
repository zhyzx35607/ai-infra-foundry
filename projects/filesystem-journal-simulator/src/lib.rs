//! Filesystem-style metadata journaling, persistence boundaries, and crash recovery.
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalMode { Writeback, Ordered, DataJournal }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation { pub key: String, pub value: Option<String>, pub data_blocks: u32 }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction { pub id: u64, pub operations: Vec<Operation> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Data, Metadata, Commit, Checkpoint }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistenceEvent { pub transaction: u64, pub phase: Phase, pub operation_count: usize }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashPoint { AfterData(usize), AfterMetadata(usize), BeforeCommit, AfterCommit, AfterCheckpoint }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovery { pub state: BTreeMap<String,String>, pub replayed: Vec<u64>, pub discarded: Vec<u64>, pub replayed_operations: usize, pub journal_occupancy: usize, pub events: Vec<PersistenceEvent> }

pub fn simulate(txns: &[Transaction], mode: JournalMode, crash: Option<CrashPoint>) -> Recovery {
    let mut state = BTreeMap::new(); let mut replayed=Vec::new(); let mut discarded=Vec::new(); let mut events=Vec::new(); let mut log: Vec<(u64, Vec<Operation>)>=Vec::new(); let mut checkpointed=0usize; let mut crashed=false;
    for t in txns {
        if t.operations.is_empty() { continue; }
        let blocks: usize=t.operations.iter().map(|o|o.data_blocks as usize).sum();
        let data_persisted=mode != JournalMode::Writeback;
        if data_persisted { events.push(PersistenceEvent{transaction:t.id,phase:Phase::Data,operation_count:blocks}); }
        if crash == Some(CrashPoint::AfterData(blocks)) && data_persisted { discarded.push(t.id); crashed=true; break; }
        events.push(PersistenceEvent{transaction:t.id,phase:Phase::Metadata,operation_count:t.operations.len()});
        if crash == Some(CrashPoint::AfterMetadata(t.operations.len())) { discarded.push(t.id); crashed=true; break; }
        if crash == Some(CrashPoint::BeforeCommit) { discarded.push(t.id); crashed=true; break; }
        events.push(PersistenceEvent{transaction:t.id,phase:Phase::Commit,operation_count:1}); log.push((t.id,t.operations.clone()));
        if crash == Some(CrashPoint::AfterCommit) { crashed=true; break; }
        for op in &t.operations { apply(&mut state,op); }
        checkpointed+=1; events.push(PersistenceEvent{transaction:t.id,phase:Phase::Checkpoint,operation_count:t.operations.len()});
        if crash == Some(CrashPoint::AfterCheckpoint) { crashed=true; break; }
    }
    let mut recovery_state=BTreeMap::new(); let mut replayed_operations=0;
    for (id,ops) in &log { for op in ops { apply(&mut recovery_state,op); replayed_operations+=1; } replayed.push(*id); }
    let committed: Vec<u64>=log.iter().map(|x|x.0).collect();
    if crashed { for t in txns { if !committed.contains(&t.id) && !discarded.contains(&t.id) { discarded.push(t.id); } } }
    Recovery{state:recovery_state,replayed,discarded,replayed_operations,journal_occupancy:log.len().saturating_sub(checkpointed),events}
}
fn apply(state:&mut BTreeMap<String,String>,op:&Operation) { if let Some(v)=&op.value { state.insert(op.key.clone(),v.clone()); } else { state.remove(&op.key); } }

#[cfg(test)] mod tests {
 use super::*;
 fn tx(id:u64)->Transaction { Transaction{id,operations:vec![Operation{key:"file".into(),value:Some(id.to_string()),data_blocks:2}]} }
 #[test] fn commit_boundary_controls_replay_and_incomplete_work_is_discarded() {
  let ts=vec![tx(1),tx(2)];
  let before=simulate(&ts,JournalMode::Ordered,Some(CrashPoint::BeforeCommit));
  assert!(before.replayed.is_empty()); assert_eq!(before.discarded,vec![1,2]); assert!(before.state.is_empty());
  let after=simulate(&ts,JournalMode::Ordered,Some(CrashPoint::AfterCommit));
  assert_eq!(after.state.get("file").map(String::as_str),Some("1")); assert_eq!(after.replayed_operations,1); assert_eq!(after.journal_occupancy,1); assert_eq!(after.discarded,vec![2]);
 }
}
