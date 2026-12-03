use mvcc_lsm_kernel::{Mutation, Store};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> io::Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let path = PathBuf::from(format!(".engine-test-{}-{nonce}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn acknowledged_batches_survive_flush_compaction_and_restart() -> io::Result<()> {
    let workspace = Workspace::new()?;
    let mut store = Store::open(&workspace.0)?;
    store.write_batch(vec![
        put(b"a", b"old"),
        put(b"b", b"kept"),
        put(b"c", b"removed"),
    ])?;
    store.flush_with_crash(None)?;
    let snapshot = store.snapshot();

    store.write_batch(vec![put(b"a", b"new"), delete(b"c"), put(b"d", b"tail")])?;
    store.flush_with_crash(None)?;
    assert!(store.compact_two_runs()?);

    assert_eq!(
        store.scan(&snapshot, Some(b"a"), Some(b"d"))?,
        vec![
            (b"a".to_vec(), b"old".to_vec()),
            (b"b".to_vec(), b"kept".to_vec()),
            (b"c".to_vec(), b"removed".to_vec()),
        ]
    );
    drop(snapshot);
    drop(store);

    let mut reopened = Store::open(&workspace.0)?;
    let current = reopened.snapshot();
    assert_eq!(
        reopened.scan(&current, None, None)?,
        vec![
            (b"a".to_vec(), b"new".to_vec()),
            (b"b".to_vec(), b"kept".to_vec()),
            (b"d".to_vec(), b"tail".to_vec()),
        ]
    );
    Ok(())
}

fn put(key: &[u8], value: &[u8]) -> Mutation {
    Mutation::Put {
        key: key.to_vec(),
        value: value.to_vec(),
    }
}

fn delete(key: &[u8]) -> Mutation {
    Mutation::Delete { key: key.to_vec() }
}
