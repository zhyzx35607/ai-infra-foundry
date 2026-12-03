use filesystem_journal_simulator::{simulate,CrashPoint,JournalMode,Operation,Transaction};
use std::env;
fn main(){
 let mut mode=JournalMode::Ordered; let mut crash=None; let mut count=3u64; let mut args=env::args().skip(1);
 while let Some(a)=args.next(){match a.as_str(){"--mode"=>mode=match args.next().as_deref(){Some("ordered")=>JournalMode::Ordered,Some("writeback")=>JournalMode::Writeback,Some("data-journal")=>JournalMode::DataJournal,_=>fail("mode must be ordered, writeback, or data-journal")},"--crash"=>crash=Some(match args.next().as_deref(){Some("before-commit")=>CrashPoint::BeforeCommit,Some("after-commit")=>CrashPoint::AfterCommit,Some("after-data")=>CrashPoint::AfterData(2),Some("after-metadata")=>CrashPoint::AfterMetadata(1),Some("after-checkpoint")=>CrashPoint::AfterCheckpoint,_=>fail("unknown crash point")}),"--transactions"=>count=args.next().and_then(|v|v.parse().ok()).unwrap_or_else(||fail("invalid transaction count")),_=>fail("unknown argument")}}
 let txns:Vec<_>=(1..=count).map(|id|Transaction{id,operations:vec![Operation{key:format!("inode/{id}"),value:Some(format!("generation-{id}")),data_blocks:2}]}).collect();
 let r=simulate(&txns,mode,crash); println!("committed_replayed={} discarded={} replayed_operations={} journal_occupancy={} recovered_entries={}",r.replayed.len(),r.discarded.len(),r.replayed_operations,r.journal_occupancy,r.state.len());
}
fn fail(s:&str)->!{eprintln!("{s}");std::process::exit(2)}
