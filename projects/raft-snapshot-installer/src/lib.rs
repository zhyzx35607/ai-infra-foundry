pub mod cli;
pub mod protocol;
mod receiver;

use protocol::{chunks_from_bytes, SnapshotManifest};
use receiver::SnapshotReceiver;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub use receiver::{InstallOutcome, ReceiverError as SnapshotError, SnapshotReceiver as Receiver};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimulationReport {
    pub status: String,
    pub snapshot_index: u64,
    pub snapshot_term: u64,
    pub total_chunks: u64,
    pub received_chunks: u64,
    pub resumed: bool,
    pub digest: String,
    pub installed: bool,
}

#[derive(Deserialize)]
struct Fixture {
    last_included_index: u64,
    last_included_term: u64,
    #[serde(default = "default_chunk_size")]
    chunk_size: usize,
    state: serde_json::Value,
}

fn default_chunk_size() -> usize {
    64
}

/// Execute a deterministic sender/receiver run. An injected interruption leaves a durable
/// staging session; with `resume`, this same invocation reconnects and completes the transfer.
pub fn simulate(
    fixture_path: &Path,
    interrupt_after: Option<usize>,
    resume: bool,
) -> Result<SimulationReport, SnapshotError> {
    let fixture_bytes = fs::read(fixture_path)?;
    let fixture: Fixture = serde_json::from_slice(&fixture_bytes)
        .map_err(|e| SnapshotError::invalid(format!("invalid fixture: {e}")))?;
    let payload = serde_json::to_vec(&fixture.state)
        .map_err(|e| SnapshotError::invalid(format!("cannot encode fixture state: {e}")))?;
    let (manifest, chunks) = chunks_from_bytes(
        &payload,
        fixture.last_included_index,
        fixture.last_included_term,
        fixture.chunk_size,
    )
    .map_err(SnapshotError::invalid)?;

    let state_root = fixture_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(".snapshot-installer-state");
    let receiver = SnapshotReceiver::open(&state_root)?;
    if let Some((index, term, digest)) = receiver.installed_status()? {
        if index == manifest.last_included_index
            && term == manifest.last_included_term
            && digest == manifest.digest
        {
            return Ok(report(
                &manifest,
                manifest.chunk_count,
                false,
                true,
                "already_installed",
            ));
        }
    }
    let already_staged = receiver.begin(&manifest)?;
    if let Some(limit) = interrupt_after {
        let target = limit.min(chunks.len());
        let mut received = receiver.received_count(&manifest.snapshot_id)? as usize;
        for chunk in &chunks {
            if received >= target {
                break;
            }
            if receiver.has_chunk(&manifest.snapshot_id, chunk.sequence)? {
                continue;
            }
            receiver.receive_chunk(chunk)?;
            received += 1;
        }
        let received_before = receiver.received_count(&manifest.snapshot_id)?;
        if !resume {
            return Ok(report(
                &manifest,
                received_before,
                false,
                false,
                "interrupted",
            ));
        }
        // Model a process loss: only durable chunks survive this receiver instance.
        drop(receiver);
        let receiver = SnapshotReceiver::open(&state_root)?;
        receiver.begin(&manifest)?;
        return complete_transfer(&receiver, &manifest, &chunks, true);
    }

    complete_transfer(&receiver, &manifest, &chunks, already_staged)
}

fn complete_transfer(
    receiver: &SnapshotReceiver,
    manifest: &SnapshotManifest,
    chunks: &[protocol::SnapshotChunk],
    resumed: bool,
) -> Result<SimulationReport, SnapshotError> {
    for chunk in chunks {
        if !receiver.has_chunk(&manifest.snapshot_id, chunk.sequence)? {
            receiver.receive_chunk(chunk)?;
        }
    }
    let outcome = receiver.install(&manifest.snapshot_id)?;
    let status = match outcome {
        InstallOutcome::Installed => "installed",
        InstallOutcome::AlreadyInstalled => "already_installed",
    };
    Ok(report(
        manifest,
        manifest.chunk_count,
        resumed,
        true,
        status,
    ))
}

fn report(
    manifest: &SnapshotManifest,
    received_chunks: u64,
    resumed: bool,
    installed: bool,
    status: &str,
) -> SimulationReport {
    SimulationReport {
        status: status.to_owned(),
        snapshot_index: manifest.last_included_index,
        snapshot_term: manifest.last_included_term,
        total_chunks: manifest.chunk_count,
        received_chunks,
        resumed,
        digest: manifest.digest.clone(),
        installed,
    }
}
