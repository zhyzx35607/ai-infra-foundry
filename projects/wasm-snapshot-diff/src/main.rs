use clap::{Parser, Subcommand};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
use wasm_snapshot_diff::{
    canonical_json,
    patch::{apply_patch, diff_snapshots},
    schema::{
        DataSegment, DataSegmentMode, GlobalState, GlobalValue, HostHandle, MemoryPage,
        MemorySnapshot, ModuleIdentity, Snapshot, TableElementType, TableEntry, TableSnapshot,
        FORMAT_VERSION, PAGE_SIZE,
    },
    Limits, Result,
};

const BINARY_MAGIC: &[u8; 8] = b"WSDIFF01";
const DEFAULT_MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "wasm-snapshot-diff",
    about = "Inspect, diff, and restore bounded runtime-neutral WebAssembly snapshots"
)]
struct Cli {
    /// Bound each input file before parsing it.
    #[arg(long, global = true, default_value_t = DEFAULT_MAX_INPUT_BYTES)]
    max_input_bytes: usize,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate and summarize one JSON or framed-binary snapshot.
    Inspect { snapshot: PathBuf },
    /// Plan a compatible transition between two snapshots.
    Diff {
        before: PathBuf,
        after: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Apply a validated diff plan to a base snapshot.
    Apply {
        before: PathBuf,
        patch: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Write the restored snapshot in WSDIFF01 framed binary form.
        #[arg(long)]
        binary: bool,
    },
    /// Write deterministic compatible JSON and framed-binary fixtures.
    #[command(alias = "generate")]
    Fixtures {
        #[arg(default_value = "fixtures")]
        output_dir: PathBuf,
    },
}

#[derive(Serialize)]
struct SnapshotInspection<'a> {
    format_version: u32,
    module: &'a ModuleIdentity,
    memory_index: u32,
    page_size: u64,
    current_pages: usize,
    minimum_pages: u64,
    maximum_pages: Option<u64>,
    mutable_globals: Vec<u32>,
    tables: usize,
    data_segments: usize,
    host_handles: usize,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    if cli.max_input_bytes == 0 {
        return Err(invalid("--max-input-bytes must be positive").into());
    }
    let limits = Limits {
        max_snapshot_bytes: cli.max_input_bytes,
        ..Limits::default()
    };

    match cli.command {
        Command::Inspect { snapshot } => {
            let snapshot = read_snapshot(&snapshot, cli.max_input_bytes, &limits)?;
            let result = SnapshotInspection {
                format_version: snapshot.format_version,
                module: &snapshot.module,
                memory_index: snapshot.memory.index,
                page_size: snapshot.memory.page_size,
                current_pages: snapshot.memory.pages.len(),
                minimum_pages: snapshot.memory.minimum_pages,
                maximum_pages: snapshot.memory.maximum_pages,
                mutable_globals: snapshot
                    .globals
                    .iter()
                    .filter(|global| global.mutable)
                    .map(|global| global.index)
                    .collect(),
                tables: snapshot.tables.len(),
                data_segments: snapshot.data_segments.len(),
                host_handles: snapshot.handles.len(),
            };
            write_json(None, &result)?;
        }
        Command::Diff {
            before,
            after,
            output,
        } => {
            let before = read_snapshot(&before, cli.max_input_bytes, &limits)?;
            let after = read_snapshot(&after, cli.max_input_bytes, &limits)?;
            let patch = diff_snapshots(&before, &after)?;
            write_json(output.as_deref(), &patch)?;
        }
        Command::Apply {
            before,
            patch,
            output,
            binary,
        } => {
            let before = read_snapshot(&before, cli.max_input_bytes, &limits)?;
            let patch: wasm_snapshot_diff::patch::Patch = read_json(&patch, cli.max_input_bytes)?;
            let restored = apply_patch(&before, &patch)?;
            restored.validate(&limits)?;
            let encoded = if binary {
                encode_binary(&restored)?
            } else {
                canonical_json(&restored)?.into_bytes()
            };
            write_bytes(output.as_deref(), &encoded, !binary)?;
        }
        Command::Fixtures { output_dir } => {
            generate_fixtures(&output_dir, &limits)?;
            println!("{}", output_dir.display());
        }
    }
    Ok(())
}

fn read_bounded(path: &Path, maximum: usize) -> Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let read_limit = maximum
        .checked_add(1)
        .and_then(|limit| u64::try_from(limit).ok())
        .unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(wasm_snapshot_diff::Error::Bounds(format!(
            "input {} exceeds {maximum} bytes",
            path.display()
        )));
    }
    Ok(bytes)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path, maximum: usize) -> Result<T> {
    let bytes = read_bounded(path, maximum)?;
    serde_json::from_slice(&bytes)
        .map_err(|error| wasm_snapshot_diff::Error::Serialization(error.to_string()))
}

fn read_snapshot(path: &Path, maximum: usize, limits: &Limits) -> Result<Snapshot> {
    let bytes = read_bounded(path, maximum)?;
    let json = if bytes.starts_with(BINARY_MAGIC) {
        decode_binary(&bytes, maximum)?
    } else {
        bytes.as_slice()
    };
    let snapshot: Snapshot = serde_json::from_slice(json)
        .map_err(|error| wasm_snapshot_diff::Error::Serialization(error.to_string()))?;
    snapshot.validate(limits)?;
    Ok(snapshot)
}

fn decode_binary(bytes: &[u8], maximum: usize) -> Result<&[u8]> {
    if bytes.len() < 16 {
        return Err(wasm_snapshot_diff::Error::Invalid(
            "truncated WSDIFF01 binary header".into(),
        ));
    }
    let body_length = u64::from_le_bytes(
        bytes[8..16]
            .try_into()
            .map_err(|_| invalid("invalid WSDIFF01 body length"))?,
    );
    let body_length = usize::try_from(body_length)
        .map_err(|_| wasm_snapshot_diff::Error::Bounds("binary body length overflow".into()))?;
    if body_length > maximum {
        return Err(wasm_snapshot_diff::Error::Bounds(format!(
            "binary snapshot body exceeds {maximum} bytes"
        )));
    }
    let expected_length = 16usize
        .checked_add(body_length)
        .ok_or_else(|| wasm_snapshot_diff::Error::Bounds("binary length overflow".into()))?;
    if bytes.len() != expected_length {
        let reason = if bytes.len() < expected_length {
            "truncated WSDIFF01 body"
        } else {
            "trailing bytes after WSDIFF01 body"
        };
        return Err(wasm_snapshot_diff::Error::Invalid(reason.into()));
    }
    Ok(&bytes[16..])
}

fn encode_binary(snapshot: &Snapshot) -> Result<Vec<u8>> {
    let json = canonical_json(snapshot)?;
    let body_length = u64::try_from(json.len())
        .map_err(|_| wasm_snapshot_diff::Error::Bounds("snapshot body length overflow".into()))?;
    let capacity = 16usize
        .checked_add(json.len())
        .ok_or_else(|| wasm_snapshot_diff::Error::Bounds("binary length overflow".into()))?;
    let mut bytes = Vec::with_capacity(capacity);
    bytes.extend_from_slice(BINARY_MAGIC);
    bytes.extend_from_slice(&body_length.to_le_bytes());
    bytes.extend_from_slice(json.as_bytes());
    Ok(bytes)
}

fn write_json<T: Serialize>(path: Option<&Path>, value: &T) -> Result<()> {
    write_bytes(path, canonical_json(value)?.as_bytes(), true)
}

fn write_bytes(path: Option<&Path>, bytes: &[u8], newline: bool) -> Result<()> {
    if let Some(path) = path {
        fs::write(path, bytes)?;
    } else {
        io::stdout().write_all(bytes)?;
        if newline {
            io::stdout().write_all(b"\n")?;
        }
    }
    Ok(())
}

fn generate_fixtures(directory: &Path, limits: &Limits) -> Result<()> {
    let mut before_page = vec![0; PAGE_SIZE];
    for (index, byte) in before_page.iter_mut().enumerate() {
        // A deterministic pattern gives the XOR encoder nonzero source bytes while
        // remaining cheap to regenerate and review.
        *byte = ((index.wrapping_mul(17) + index / 251) % 256) as u8;
    }
    let mut after_page = before_page.clone();
    after_page[0] ^= 0x5a;
    after_page[4096..4128].fill(0);
    after_page[8192..8216].copy_from_slice(&[0xa5; 24]);

    let base = Snapshot {
        format_version: FORMAT_VERSION,
        module: ModuleIdentity {
            fingerprint: "a1".repeat(32),
            name: Some("snapshot-fixture".into()),
        },
        memory: MemorySnapshot {
            index: 0,
            page_size: PAGE_SIZE as u64,
            minimum_pages: 1,
            maximum_pages: Some(2),
            pages: vec![MemoryPage {
                index: 0,
                bytes: before_page,
            }],
        },
        globals: vec![
            GlobalState {
                index: 0,
                name: Some("counter".into()),
                mutable: true,
                value: GlobalValue::I32(7),
            },
            GlobalState {
                index: 1,
                name: Some("host_ref".into()),
                mutable: true,
                value: GlobalValue::ExternRef(Some("host-1".into())),
            },
        ],
        tables: vec![TableSnapshot {
            index: 0,
            element_type: TableElementType::FuncRef,
            minimum: 2,
            maximum: Some(8),
            entries: vec![TableEntry::FuncRef(1), TableEntry::Null],
        }],
        data_segments: vec![DataSegment {
            index: 0,
            mode: DataSegmentMode::Active,
            memory_index: Some(0),
            offset: Some(64),
            dropped: false,
            bytes: vec![0x11, 0x22, 0x33, 0x44],
        }],
        handles: vec![HostHandle {
            id: "host-1".into(),
            owner: "fixture-host".into(),
            kind: "buffer".into(),
            transferable: true,
            state: vec![1, 2, 3],
        }],
    };
    let mut target = base.clone();
    target.memory.pages[0].bytes = after_page;
    target.globals[0].value = GlobalValue::I32(42);
    target.tables[0].entries = vec![TableEntry::Null, TableEntry::FuncRef(3)];
    target.data_segments[0].bytes = vec![0x11, 0x99, 0x33, 0x44];
    target.handles[0].state = vec![1, 2, 3, 4];

    base.validate(limits)?;
    target.validate(limits)?;
    let mut incompatible = target.clone();
    incompatible.memory.maximum_pages = Some(3);
    incompatible.validate(limits)?;
    let patch = diff_snapshots(&base, &target)?;
    let restored = apply_patch(&base, &patch)?;
    if restored != target {
        return Err(wasm_snapshot_diff::Error::Patch(
            "fixture patch did not reconstruct target snapshot".into(),
        ));
    }

    fs::create_dir_all(directory)?;
    write_file(
        directory.join("before.json"),
        canonical_json(&base)?.as_bytes(),
    )?;
    write_file(
        directory.join("after.json"),
        canonical_json(&target)?.as_bytes(),
    )?;
    write_file(
        directory.join("incompatible.json"),
        canonical_json(&incompatible)?.as_bytes(),
    )?;
    write_file(directory.join("before.wsnap"), &encode_binary(&base)?)?;
    write_file(directory.join("after.wsnap"), &encode_binary(&target)?)?;
    write_file(
        directory.join("patch.json"),
        canonical_json(&patch)?.as_bytes(),
    )?;
    write_file(
        directory.join("restored.json"),
        canonical_json(&restored)?.as_bytes(),
    )?;
    Ok(())
}

fn write_file(path: PathBuf, bytes: &[u8]) -> Result<()> {
    fs::write(path, bytes)?;
    Ok(())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
