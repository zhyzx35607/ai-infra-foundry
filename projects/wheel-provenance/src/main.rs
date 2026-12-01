use clap::Parser;
use std::{collections::BTreeMap, fs, path::PathBuf, process};
use wheel_provenance::{
    audit, audit_with_verifier, Ed25519Verifier, Limits, ProvenanceInput, TrustStore,
};

#[derive(Parser)]
#[command(about = "Bounded Python wheel metadata and provenance auditor")]
struct Args {
    wheel: PathBuf,
    #[arg(long)]
    provenance: Option<PathBuf>,
    /// JSON object mapping key IDs to base64url Ed25519 public keys.
    #[arg(long)]
    trust_store: Option<PathBuf>,
    #[arg(long, default_value_t=128<<20)]
    max_compressed: u64,
    #[arg(long, default_value_t=512<<20)]
    max_uncompressed: u64,
    #[arg(long, default_value_t = 4096)]
    max_entries: usize,
    #[arg(long, default_value_t = 1024)]
    max_path: usize,
    #[arg(long, default_value_t = 200)]
    max_ratio: u64,
}
fn main() {
    let a = Args::parse();
    let result = (|| -> Result<_, String> {
        let data = fs::read(&a.wheel).map_err(|e| e.to_string())?;
        let prov = match a.provenance {
            Some(p) => Some(
                serde_json::from_slice::<ProvenanceInput>(&fs::read(p).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?,
            ),
            None => None,
        };
        let verify_signatures = a.trust_store.is_some();
        let keys: BTreeMap<String, String> = match &a.trust_store {
            Some(p) => serde_json::from_slice(&fs::read(p).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
            None => BTreeMap::new(),
        };
        struct Store(BTreeMap<String, String>);
        impl TrustStore for Store {
            fn key(&self, id: &str) -> Option<[u8; 32]> {
                use base64::Engine;
                self.0
                    .get(id)
                    .and_then(|v| {
                        base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .decode(v)
                            .ok()
                    })
                    .and_then(|v| v.try_into().ok())
            }
        }
        let store = Store(keys);
        let verifier = Ed25519Verifier {
            trust_store: &store,
        };
        let limits = Limits {
            compressed_bytes: a.max_compressed,
            uncompressed_bytes: a.max_uncompressed,
            entries: a.max_entries,
            path_bytes: a.max_path,
            ratio: a.max_ratio,
        };
        let filename = a.wheel.file_name().and_then(|s| s.to_str()).unwrap_or("");
        Ok(if verify_signatures {
            audit_with_verifier(filename, &data, &limits, prov.as_ref(), &verifier)
        } else {
            audit(filename, &data, &limits, prov.as_ref())
        })
    })();
    match result {
        Ok(r) => {
            println!("{}", serde_json::to_string(&r).unwrap());
            if !r.findings.is_empty() {
                process::exit(2)
            }
        }
        Err(e) => {
            println!(
                "{{\"code\":\"INPUT_ERROR\",\"message\":{}}}",
                serde_json::to_string(&e).unwrap()
            );
            process::exit(2)
        }
    }
}
