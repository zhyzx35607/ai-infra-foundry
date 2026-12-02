use clap::Parser;
use serde::Serialize;
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process,
};

const MAX_FILE_BYTES: u64 = 1_048_576;
const REPORT_VERSION: u32 = 1;

#[derive(Parser)]
#[command(
    version,
    about = "Compare model and tokenizer JSON metadata semantically"
)]
struct Args {
    /// Directory containing model config/tokenizer metadata (or a JSON file).
    before: PathBuf,
    /// Directory containing candidate metadata (or a JSON file).
    after: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Class {
    Compatible,
    Behavioral,
    Breaking,
}

#[derive(Serialize)]
struct Finding {
    path: String,
    category: String,
    severity: Class,
    before: Option<Value>,
    after: Option<Value>,
    explanation: String,
}

#[derive(Serialize)]
struct Report {
    version: u32,
    classification: Class,
    findings: Vec<Finding>,
    unknown_changes: Vec<Finding>,
}

fn read_json(path: &Path) -> Result<Value, String> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("{} exceeds the 1 MiB input limit", path.display()));
    }
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: invalid JSON: {e}", path.display()))
}

fn load(path: &Path) -> Result<BTreeMap<String, Value>, String> {
    if path.is_file() {
        let mut m = BTreeMap::new();
        m.insert(
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            read_json(path)?,
        );
        return Ok(m);
    }
    if !path.is_dir() {
        return Err(format!("{} is not a file or directory", path.display()));
    }
    let mut out = BTreeMap::new();
    for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let p = entry.path();
        if p.is_file() && p.extension().is_some_and(|x| x == "json") {
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            out.insert(name, read_json(&p)?);
        }
    }
    if out.is_empty() {
        return Err(format!(
            "{} contains no top-level JSON files",
            path.display()
        ));
    }
    Ok(out)
}

fn fields(
    file: &str,
    root: &Value,
) -> (BTreeMap<String, (String, Value)>, BTreeMap<String, Value>) {
    let recognized: &[(&str, &str)] = if file.to_ascii_lowercase().contains("token") {
        &[
            ("vocab_size", "vocabulary"),
            ("model", "vocabulary"),
            ("added_tokens", "vocabulary"),
            ("added_tokens_decoder", "vocabulary"),
            ("bos_token_id", "special_token"),
            ("eos_token_id", "special_token"),
            ("pad_token_id", "special_token"),
            ("unk_token_id", "special_token"),
            ("sep_token_id", "special_token"),
            ("cls_token_id", "special_token"),
            ("bos_token", "special_token"),
            ("eos_token", "special_token"),
            ("pad_token", "special_token"),
            ("unk_token", "special_token"),
            ("model_max_length", "position"),
            ("padding_side", "tokenizer_behavior"),
            ("truncation_side", "tokenizer_behavior"),
        ]
    } else {
        &[
            ("model_type", "architecture"),
            ("architectures", "architecture"),
            ("num_hidden_layers", "architecture"),
            ("num_layers", "architecture"),
            ("hidden_size", "dimension"),
            ("d_model", "dimension"),
            ("n_embd", "dimension"),
            ("num_attention_heads", "dimension"),
            ("num_heads", "dimension"),
            ("num_key_value_heads", "dimension"),
            ("intermediate_size", "dimension"),
            ("vocab_size", "vocabulary"),
            ("tie_word_embeddings", "checkpoint"),
            ("max_position_embeddings", "position"),
            ("n_positions", "position"),
            ("rope_theta", "position"),
            ("rope_scaling", "position"),
            ("sliding_window", "position"),
            ("bos_token_id", "special_token"),
            ("eos_token_id", "special_token"),
            ("pad_token_id", "special_token"),
            ("unk_token_id", "special_token"),
            ("decoder_start_token_id", "special_token"),
            ("max_length", "generation"),
            ("min_length", "generation"),
            ("do_sample", "generation"),
            ("temperature", "generation"),
            ("top_p", "generation"),
            ("top_k", "generation"),
            ("repetition_penalty", "generation"),
            ("num_beams", "generation"),
        ]
    };
    let mut known = BTreeMap::new();
    let mut unknown = Map::new();
    if let Some(obj) = root.as_object() {
        for (k, v) in obj {
            if let Some((_, cat)) = recognized.iter().find(|(name, _)| *name == k) {
                known.insert(format!("{file}.{k}"), (cat.to_string(), v.clone()));
            } else if file.to_ascii_lowercase().contains("token") && k == "model" {
                known.insert(format!("{file}.model"), ("vocabulary".into(), v.clone()));
            } else {
                unknown.insert(k.clone(), v.clone());
            }
        }
    }
    (known, unknown.into_iter().collect())
}

fn compare(a: BTreeMap<String, (String, Value)>, b: BTreeMap<String, (String, Value)>) -> Report {
    let mut findings = Vec::new();
    let names: BTreeMap<String, ()> = a.keys().chain(b.keys()).cloned().map(|k| (k, ())).collect();
    let mut severity = Class::Compatible;
    for path in names.keys() {
        if a.get(path) == b.get(path) {
            continue;
        }
        let category = a
            .get(path)
            .or_else(|| b.get(path))
            .map(|x| x.0.clone())
            .unwrap_or_default();
        let class = match category.as_str() {
            "architecture" | "dimension" | "vocabulary" | "special_token" | "checkpoint" => {
                Class::Breaking
            }
            "position" | "generation" | "tokenizer_behavior" => Class::Behavioral,
            _ => Class::Compatible,
        };
        severity = severity.max(class);
        findings.push(Finding {
            path: path.clone(),
            category,
            severity: class,
            before: a.get(path).map(|x| x.1.clone()),
            after: b.get(path).map(|x| x.1.clone()),
            explanation: explanation(path, class),
        });
    }
    Report {
        version: REPORT_VERSION,
        classification: severity,
        findings,
        unknown_changes: Vec::new(),
    }
}

fn explanation(path: &str, class: Class) -> String {
    match class {
        Class::Breaking => format!(
            "{path} changes a tensor shape, token mapping, architecture, or checkpoint assumption."
        ),
        Class::Behavioral => format!("{path} changes positional or generation behavior."),
        Class::Compatible => {
            format!("{path} changes metadata without a recognized compatibility impact.")
        }
    }
}

fn execute(args: Args) -> Result<Report, String> {
    let left = load(&args.before)?;
    let right = load(&args.after)?;
    let files: BTreeMap<String, ()> = left
        .keys()
        .chain(right.keys())
        .cloned()
        .map(|x| (x, ()))
        .collect();
    let mut all = Vec::new();
    let mut unknown = Vec::new();
    let mut class = Class::Compatible;
    for file in files.keys() {
        let (a, ua) = fields(file, left.get(file).unwrap_or(&Value::Null));
        let (b, ub) = fields(file, right.get(file).unwrap_or(&Value::Null));
        let mut report = compare(a, b);
        class = class.max(report.classification);
        all.append(&mut report.findings);
        let keys: BTreeMap<String, ()> = ua
            .keys()
            .chain(ub.keys())
            .cloned()
            .map(|k| (k, ()))
            .collect();
        for key in keys.keys() {
            if ua.get(key) != ub.get(key) {
                unknown.push(Finding{path:format!("{file}.{key}"),category:"unknown".into(),severity:Class::Compatible,before:ua.get(key).cloned(),after:ub.get(key).cloned(),explanation:"Unrecognized field retained for transparent review; no semantic rule was applied.".into()});
            }
        }
    }
    Ok(Report {
        version: REPORT_VERSION,
        classification: class,
        findings: all,
        unknown_changes: unknown,
    })
}

fn main() {
    let args = Args::parse();
    match execute(args) {
        Ok(report) => {
            let incompatible = report.classification == Class::Breaking;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("report serializes")
            );
            if incompatible {
                process::exit(2)
            }
        }
        Err(e) => {
            eprintln!("model-config-diff: {e}");
            process::exit(3)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(path: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)
    }
    fn run(before: &str, after: &str) -> Report {
        execute(Args {
            before: fixture(before),
            after: fixture(after),
        })
        .unwrap()
    }
    #[test]
    fn classifier_orders_impact() {
        let a = BTreeMap::from([("x.hidden_size".into(), ("dimension".into(), Value::from(8)))]);
        let b = BTreeMap::from([(
            "x.hidden_size".into(),
            ("dimension".into(), Value::from(16)),
        )]);
        assert_eq!(compare(a, b).classification, Class::Breaking);
    }
    #[test]
    fn parse_rejects_bad_json() {
        let p = std::env::temp_dir().join(format!("model-config-diff-{}.json", process::id()));
        fs::write(&p, b"{").unwrap();
        assert!(read_json(&p).unwrap_err().contains("invalid JSON"));
        let _ = fs::remove_file(p);
    }
    #[test]
    fn fixture_classes_and_serialization_are_stable() {
        let compatible = run("fixtures/compatible/before", "fixtures/compatible/after");
        assert_eq!(compatible.classification, Class::Compatible);
        assert_eq!(compatible.unknown_changes.len(), 1);
        let behavioral = run("fixtures/behavioral/before", "fixtures/behavioral/after");
        assert_eq!(behavioral.classification, Class::Behavioral);
        let breaking = run("fixtures/breaking/before", "fixtures/breaking/after");
        assert_eq!(breaking.classification, Class::Breaking);
        let encoded = serde_json::to_string(&breaking).unwrap();
        assert_eq!(encoded, serde_json::to_string(&breaking).unwrap());
        assert_eq!(
            breaking
                .findings
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec!["config.json.bos_token_id", "config.json.hidden_size"]
        );
    }
    #[test]
    fn oversized_file_is_rejected_before_parsing() {
        let p =
            std::env::temp_dir().join(format!("model-config-diff-large-{}.json", process::id()));
        fs::write(&p, vec![b' '; (MAX_FILE_BYTES + 1) as usize]).unwrap();
        assert!(read_json(&p).unwrap_err().contains("1 MiB input limit"));
        let _ = fs::remove_file(p);
    }
}
