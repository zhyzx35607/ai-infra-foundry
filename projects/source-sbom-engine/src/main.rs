use clap::Parser;
use source_sbom_engine::{scan_excluding, Policy, UnknownAction};
use std::{collections::BTreeSet, fs, path::PathBuf, process};
#[derive(Parser)]
#[command(about = "Offline source lockfile inventory and license policy engine")]
struct Args {
    #[arg(default_value = ".")]
    root: PathBuf,
    #[arg(long)]
    output: Option<PathBuf>,
    #[arg(long)]
    policy: Option<PathBuf>,
}
#[derive(serde::Deserialize)]
struct PolicyFile {
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
    #[serde(default = "default_unknown")]
    unknown: String,
}
fn default_unknown() -> String {
    "deny".into()
}
fn main() {
    let a = Args::parse();
    let result = (|| -> Result<bool, String> {
        let excluded = a
            .output
            .as_deref()
            .filter(|output| output.starts_with(&a.root));
        let bom = scan_excluding(&a.root, excluded)?;
        let policies = if let Some(path) = a.policy {
            let f: PolicyFile = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            let unknown = match f.unknown.as_str() {
                "allow" => UnknownAction::Allow,
                "deny" => UnknownAction::Deny,
                _ => return Err("policy unknown must be allow or deny".into()),
            };
            Policy {
                allow: f.allow.into_iter().collect::<BTreeSet<_>>(),
                deny: f.deny.into_iter().collect(),
                unknown,
            }
            .evaluate(
                &bom.components
                    .iter()
                    .map(|c| source_sbom_engine::Package {
                        name: c.name.clone(),
                        version: c.version.clone(),
                        purl: c.purl.clone(),
                        license: c.licenses.as_ref().map(|l| l.expression.clone()),
                    })
                    .collect::<Vec<_>>(),
            )
        } else {
            Vec::new()
        };
        let violations: Vec<_> = policies.iter().filter(|p| p.decision == "deny").collect();
        let mut value = serde_json::to_value(&bom).map_err(|e| e.to_string())?;
        value.as_object_mut().unwrap().insert(
            "policy_results".into(),
            serde_json::to_value(&policies).unwrap(),
        );
        let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        if let Some(out) = a.output {
            fs::write(out, text).map_err(|e| e.to_string())?
        } else {
            println!("{text}")
        }
        eprintln!(
            "{} components, {} policy violations, {} diagnostics",
            bom.components.len(),
            violations.len(),
            bom.diagnostics.len()
        );
        Ok(!violations.is_empty())
    })();
    match result {
        Ok(true) => process::exit(2),
        Ok(false) => {}
        Err(e) => {
            eprintln!("source-sbom-engine: {e}");
            process::exit(1)
        }
    }
}
