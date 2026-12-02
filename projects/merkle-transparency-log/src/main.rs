use merkle_transparency_log::{
    verify_consistency, verify_inclusion, ConsistencyProof, InclusionProof, MerkleLog,
};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};

#[derive(Deserialize)]
struct Request {
    version: u8,
    op: String,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    size: Option<usize>,
    #[serde(default)]
    old_size: Option<usize>,
    #[serde(default)]
    new_size: Option<usize>,
    #[serde(default)]
    proof: Option<serde_json::Value>,
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    old_root: Option<String>,
    #[serde(default)]
    new_root: Option<String>,
    #[serde(default)]
    count: Option<usize>,
}
#[derive(Serialize)]
struct Response {
    version: u8,
    ok: bool,
    result: serde_json::Value,
}
fn handle(r: Request, log: &mut MerkleLog) -> Result<serde_json::Value, String> {
    if r.version != 1 {
        return Err("unsupported version".into());
    }
    match r.op.as_str() {
        "append" => {
            let d = r.data.ok_or("missing data")?;
            let i = log.append(d.into_bytes()).map_err(|e| e.to_string())?;
            Ok(serde_json::json!({"index":i,"size":log.len()}))
        }
        "root" => Ok(serde_json::json!({"size":log.len(),"root":hex::encode(log.root())})),
        "prove" => {
            let i = r.index.ok_or("missing index")?;
            let n = r.size.unwrap_or(log.len());
            serde_json::to_value(log.inclusion_proof(i, n).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())
        }
        "consistency" => {
            let a = r.old_size.ok_or("missing old_size")?;
            let b = r.new_size.unwrap_or(log.len());
            serde_json::to_value(log.consistency_proof(a, b).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())
        }
        "verify" => {
            let p: InclusionProof = serde_json::from_value(r.proof.ok_or("missing proof")?)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({"valid":verify_inclusion(&p,&r.root.ok_or("missing root")?)}))
        }
        "verify_consistency" => {
            let p: ConsistencyProof = serde_json::from_value(r.proof.ok_or("missing proof")?)
                .map_err(|e| e.to_string())?;
            Ok(
                serde_json::json!({"valid":verify_consistency(&p,&r.old_root.ok_or("missing old_root")?,&r.new_root.ok_or("missing new_root")?)}),
            )
        }
        "bench" => {
            let n = r.count.unwrap_or(1000);
            let mut b = MerkleLog::new(n);
            let start = std::time::Instant::now();
            for i in 0..n {
                b.append(format!("synthetic-record-{i:016}").into_bytes())
                    .map_err(|e| e.to_string())?;
            }
            let elapsed = start.elapsed().as_nanos();
            Ok(
                serde_json::json!({"count":n,"root":hex::encode(b.root()),"append_and_root_ns":elapsed}),
            )
        }
        _ => Err("unknown operation".into()),
    }
}
fn main() {
    let stdin = io::stdin();
    let mut log = MerkleLog::default();
    for line in stdin.lock().lines() {
        let response = match line {
            Ok(line) => match serde_json::from_str::<Request>(&line) {
                Ok(r) => match handle(r, &mut log) {
                    Ok(v) => Response {
                        version: 1,
                        ok: true,
                        result: v,
                    },
                    Err(e) => Response {
                        version: 1,
                        ok: false,
                        result: serde_json::json!({"error":e}),
                    },
                },
                Err(e) => Response {
                    version: 1,
                    ok: false,
                    result: serde_json::json!({"error":e.to_string()}),
                },
            },
            Err(e) => Response {
                version: 1,
                ok: false,
                result: serde_json::json!({"error":e.to_string()}),
            },
        };
        println!("{}", serde_json::to_string(&response).unwrap());
    }
}
