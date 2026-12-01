use build_provenance_capsule::{create, read_bounded, verify, write_atomic, CreateOptions, Dependency};
use sha2::Digest;
use std::{collections::BTreeMap, env, fs, path::PathBuf};

fn main() { if let Err(e) = run() { eprintln!("build-provenance-capsule: {e}"); std::process::exit(2); } }
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("create") => {
            if args.len() < 6 { return Err("usage: build-provenance-capsule create SOURCE_ROOT OUTPUT_ROOT FILE_LIST_JSON OUTPUT.capsule [PARAMETERS_JSON] [ENVIRONMENT_JSON] [DEPENDENCIES_JSON]".into()); }
            let source_root=PathBuf::from(&args[2]); let output_root=PathBuf::from(&args[3]);
            let file_list: serde_json::Value=serde_json::from_slice(&fs::read(&args[4])?)?;
            let source_paths: Vec<String>=serde_json::from_value(file_list.get("source").cloned().ok_or("file list needs source array")?)?;
            let output_paths: Vec<String>=serde_json::from_value(file_list.get("outputs").cloned().ok_or("file list needs outputs array")?)?;
            let parameters: BTreeMap<String,String>=args.get(6).map(fs::read).transpose()?.map(|b|serde_json::from_slice(&b)).transpose()?.unwrap_or_default();
            let environment: BTreeMap<String,String>=args.get(7).map(fs::read).transpose()?.map(|b|serde_json::from_slice(&b)).transpose()?.unwrap_or_default();
            let dependencies: Vec<Dependency>=args.get(8).map(fs::read).transpose()?.map(|b|serde_json::from_slice(&b)).transpose()?.unwrap_or_default();
            let capsule=create(&CreateOptions { source_root, output_root, source_paths, output_paths, dependencies, parameters, environment })?;
            write_atomic(PathBuf::from(&args[5]).as_path(), &capsule)?;
            println!("{}",serde_json::json!({"ok":true,"capsule_bytes":capsule.len(),"sha256":hex::encode(sha2::Sha256::digest(&capsule))})); Ok(())
        }
        Some("verify") => {
            let path=args.get(2).ok_or("verify requires CAPSULE")?; let result=verify(&read_bounded(PathBuf::from(path).as_path())?);
            println!("{}",serde_json::to_string(&result)?); if !result.valid { std::process::exit(1); } Ok(())
        }
        _ => Err("usage: build-provenance-capsule create ... | verify CAPSULE".into()),
    }
}
