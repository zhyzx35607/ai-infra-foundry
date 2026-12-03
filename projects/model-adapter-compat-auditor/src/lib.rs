use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub base_model: ModelIdentity,
    pub adapter: Adapter,
    #[serde(default)]
    pub supported_quantization: Vec<Quantization>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelIdentity {
    pub identifier: String,
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub tensors: Vec<TensorMetadata>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Adapter {
    pub identifier: String,
    pub base_model_identifier: String,
    pub base_model_fingerprint: Option<String>,
    #[serde(default)]
    pub tensors: Vec<TensorMetadata>,
    #[serde(default)]
    pub target_modules: Vec<String>,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Provenance {
    pub source: Option<String>,
    pub revision: Option<String>,
    pub artifact_digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TensorMetadata {
    pub name: String,
    pub shape: Vec<u64>,
    pub role: TensorRole,
    #[serde(default)]
    pub quantization: Option<Quantization>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TensorRole { Base, LoraA, LoraB }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Quantization {
    pub scheme: String,
    pub bits: u8,
    pub group_size: Option<u32>,
    pub scale_dtype: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub severity: Severity,
    pub tensor: Option<String>,
    pub evidence: String,
    pub remediation: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Severity { Error, Warning, Info }

#[derive(Clone, Debug, Serialize)]
pub struct AuditReport {
    pub schema_version: u32,
    pub classification: Classification,
    pub unknowns: Vec<String>,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Classification { Compatible, Incompatible, Indeterminate }

#[derive(Debug)]
pub struct AuditError(pub String);
impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) }
}
impl std::error::Error for AuditError {}

fn valid_quantization(q: &Quantization) -> bool {
    matches!(q.bits, 2 | 3 | 4 | 8 | 16 | 32)
        && !q.scheme.trim().is_empty()
        && (q.group_size != Some(0))
        && q.scale_dtype.as_ref().is_none_or(|v| !v.trim().is_empty())
}

fn valid_tensors(tensors: &[TensorMetadata], label: &str) -> Result<(), AuditError> {
    let mut seen = BTreeSet::new();
    for tensor in tensors {
        if tensor.name.trim().is_empty() || !seen.insert(&tensor.name) {
            return Err(AuditError(format!("{label} tensor names must be non-empty and unique")));
        }
        if tensor.shape.is_empty() || tensor.shape.contains(&0) {
            return Err(AuditError(format!("{label} tensor {} has an empty or zero dimension", tensor.name)));
        }
    }
    Ok(())
}

pub fn audit(manifest: &Manifest) -> Result<AuditReport, AuditError> {
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(AuditError(format!("unsupported schema_version {}", manifest.schema_version)));
    }
    valid_tensors(&manifest.base_model.tensors, "base model")?;
    valid_tensors(&manifest.adapter.tensors, "adapter")?;
    let mut findings = Vec::new();
    let mut unknowns = BTreeSet::new();
    let mut add = |code: &str, severity: Severity, tensor: Option<String>, evidence: String, remediation: &str| {
        findings.push(Finding { code: code.to_string(), severity, tensor, evidence, remediation: remediation.to_string() });
    };

    if manifest.adapter.base_model_identifier != manifest.base_model.identifier {
        add("base_model_identifier_mismatch", Severity::Error, None,
            format!("adapter declares {}; manifest declares {}", manifest.adapter.base_model_identifier, manifest.base_model.identifier),
            "Use an adapter trained for this base-model identifier or correct the manifest.");
    }
    match (&manifest.base_model.fingerprint, &manifest.adapter.base_model_fingerprint) {
        (Some(base), Some(adapter)) if base != adapter => add("base_model_fingerprint_mismatch", Severity::Error, None,
            format!("base fingerprint {base} differs from adapter fingerprint {adapter}"), "Rebuild or select the adapter against the exact base-model revision."),
        (Some(_), None) | (None, Some(_)) => { unknowns.insert("base-model fingerprint agreement cannot be established because one fingerprint is absent".to_string()); }
        (None, None) => { unknowns.insert("base-model fingerprint agreement cannot be established because both fingerprints are absent".to_string()); }
        _ => {}
    }
    if manifest.base_model.fingerprint.is_none() || manifest.adapter.base_model_fingerprint.is_none() {
        add("fingerprint_unknown", Severity::Warning, None, "one or both base-model fingerprints are absent".into(), "Provide matching cryptographic fingerprints for both base model and adapter.");
    }

    let base_names: BTreeSet<_> = manifest.base_model.tensors.iter().map(|t| t.name.as_str()).collect();
    let adapters: BTreeMap<_, _> = manifest.adapter.tensors.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut module_names = BTreeSet::new();
    for module in &manifest.adapter.target_modules {
        let normalized = module.trim();
        if normalized.is_empty() || !module_names.insert(normalized) {
            add("invalid_target_module", Severity::Error, None, format!("target module declaration {module:?} is empty or duplicated"), "Declare each non-empty target module exactly once.");
        }
    }
    if manifest.adapter.target_modules.is_empty() {
        unknowns.insert("target-module coverage cannot be evaluated because no target modules are declared".to_string());
    }
    let mut covered = BTreeSet::new();
    let mut pair_by_module: BTreeMap<&str, (Option<&TensorMetadata>, Option<&TensorMetadata>)> = BTreeMap::new();
    for tensor in &manifest.adapter.tensors {
        if tensor.role == TensorRole::Base {
            if !base_names.contains(tensor.name.as_str()) {
                add("extra_tensor", Severity::Error, Some(tensor.name.clone()), "adapter declares a base tensor absent from base-model metadata".into(), "Remove the tensor or use metadata for the matching base model.");
            } else if let Some(base) = manifest.base_model.tensors.iter().find(|b| b.name == tensor.name) {
                if base.shape != tensor.shape {
                    add("shape_mismatch", Severity::Error, Some(tensor.name.clone()), format!("base shape {:?}; adapter shape {:?}", base.shape, tensor.shape), "Regenerate the adapter for the base tensor shape shown in the base manifest.");
                }
            }
            continue;
        }
        let suffix = match tensor.role { TensorRole::LoraA => "lora_A", TensorRole::LoraB => "lora_B", TensorRole::Base => unreachable!() };
        if let Some(module) = tensor.name.strip_suffix(suffix).and_then(|n| n.strip_suffix('.')) {
            covered.insert(module.to_string());
            let pair = pair_by_module.entry(module).or_default();
            if tensor.role == TensorRole::LoraA { pair.0 = Some(tensor); } else { pair.1 = Some(tensor); }
        } else {
            add("unrecognized_adapter_tensor_name", Severity::Error, Some(tensor.name.clone()), format!("{} tensor name does not end in .lora_A or .lora_B", tensor.name), "Use canonical module.lora_A and module.lora_B tensor names.");
        }
        if let Some(q) = &tensor.quantization {
            if !valid_quantization(q) {
                add("invalid_quantization_metadata", Severity::Error, Some(tensor.name.clone()), format!("invalid quantization parameters {q:?}"), "Provide a supported bit width and complete, valid quantization parameters.");
            }
        }
    }
    for module in &manifest.adapter.target_modules {
        if !covered.contains(module) {
            add("missing_target_module_tensors", Severity::Error, None, format!("target module {module} has no adapter tensors"), "Add its adapter tensor pair or remove the incorrect target declaration.");
        }
    }
    for (module, pair) in pair_by_module {
        if !module_names.contains(module) {
            add("undeclared_target_module", Severity::Warning, None, format!("adapter tensors exist for {module}, which is absent from target_modules"), "Declare the module as a target or remove its adapter tensors.");
        }
        match pair {
            (Some(a), Some(b)) => {
                if a.shape.len() != 2 || b.shape.len() != 2 {
                    add("rank_mismatch", Severity::Error, Some(format!("{module}.lora_A / {module}.lora_B")), format!("LoRA ranks are required to be 2D; got {:?} and {:?}", a.shape, b.shape), "Export both LoRA factors as rank-2 matrices.");
                } else if a.shape[0] != b.shape[1] {
                    add("rank_mismatch", Severity::Error, Some(format!("{module}.lora_A / {module}.lora_B")), format!("A rank dimension {} differs from B rank dimension {}", a.shape[0], b.shape[1]), "Use LoRA factors with equal inner rank dimensions.");
                }
                if let Some(base) = manifest.base_model.tensors.iter().find(|t| t.name == module) {
                    if base.shape.len() == 2 && (b.shape[0] != base.shape[0] || a.shape[1] != base.shape[1]) {
                        add("shape_mismatch", Severity::Error, Some(module.to_string()), format!("base shape {:?}; implied adapter update shape [{}, {}]", base.shape, b.shape[0], a.shape[1]), "Regenerate the adapter for the base module's input and output dimensions.");
                    }
                } else {
                    add("base_tensor_missing", Severity::Error, Some(module.to_string()), "adapter target module has no matching base tensor metadata".into(), "Supply base tensor metadata with the exact target-module name.");
                }
                match (&a.quantization, &b.quantization) {
                    (Some(qa), Some(qb)) if qa != qb => add("quantization_mismatch", Severity::Error, Some(module.to_string()), format!("LoRA factors have different quantization parameters {qa:?} and {qb:?}"), "Use matching quantization parameters for both factors."),
                    (Some(q), Some(_)) if !manifest.supported_quantization.contains(q) => add("unsupported_quantization", Severity::Error, Some(module.to_string()), format!("quantization {q:?} is not listed as supported"), "Use a declared supported quantization configuration or declare this exact supported configuration."),
                    (None, Some(_)) | (Some(_), None) => { unknowns.insert(format!("quantization compatibility for {module} is unknown because only one factor declares quantization")); },
                    (None, None) => { unknowns.insert(format!("quantization compatibility for {module} is unknown because neither factor declares quantization")); },
                    _ => {}
                }
            }
            (Some(t), None) | (None, Some(t)) => add("missing_tensor", Severity::Error, Some(module.to_string()), format!("{} is present but its paired LoRA factor is missing", t.name), "Include both lora_A and lora_B tensors for every target module."),
            (None, None) => {}
        }
    }
    for base in &manifest.base_model.tensors {
        if !adapters.contains_key(base.name.as_str()) {
            add("missing_tensor", Severity::Info, Some(base.name.clone()), "base tensor is not repeated in adapter metadata".into(), "No action is needed for adapter formats that store only delta tensors.");
        }
    }
    findings.sort_by(|a, b| (&a.code, &a.tensor, &a.evidence).cmp(&(&b.code, &b.tensor, &b.evidence)));
    let has_error = findings.iter().any(|f| f.severity == Severity::Error);
    let classification = if has_error { Classification::Incompatible } else if !unknowns.is_empty() { Classification::Indeterminate } else { Classification::Compatible };
    Ok(AuditReport { schema_version: SCHEMA_VERSION, classification, unknowns: unknowns.into_iter().collect(), findings })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Manifest {
        let q = Quantization { scheme: "int8".into(), bits: 8, group_size: None, scale_dtype: Some("f32".into()) };
        Manifest { schema_version: 1, base_model: ModelIdentity { identifier: "model-a".into(), fingerprint: Some("sha256:base".into()), tensors: vec![TensorMetadata { name: "layer".into(), shape: vec![8, 4], role: TensorRole::Base, quantization: None }] }, adapter: Adapter { identifier: "adapter-a".into(), base_model_identifier: "model-a".into(), base_model_fingerprint: Some("sha256:base".into()), tensors: vec![TensorMetadata { name: "layer.lora_A".into(), shape: vec![2, 4], role: TensorRole::LoraA, quantization: Some(q.clone()) }, TensorMetadata { name: "layer.lora_B".into(), shape: vec![8, 2], role: TensorRole::LoraB, quantization: Some(q.clone()) }], target_modules: vec!["layer".into()], provenance: Provenance::default() }, supported_quantization: vec![q] }
    }
    #[test] fn compatible_metadata_is_classified_compatible() { assert_eq!(audit(&sample()).unwrap().classification, Classification::Compatible); }
    #[test] fn detects_fingerprint_and_shape_mismatch() { let mut m = sample(); m.adapter.base_model_fingerprint = Some("sha256:other".into()); m.adapter.tensors[1].shape[0] = 9; let report = audit(&m).unwrap(); assert_eq!(report.classification, Classification::Incompatible); assert!(report.findings.iter().any(|f| f.code == "base_model_fingerprint_mismatch")); assert!(report.findings.iter().any(|f| f.code == "shape_mismatch")); }
    #[test] fn missing_quantization_is_explicitly_indeterminate() { let mut m = sample(); m.adapter.tensors[0].quantization = None; m.adapter.tensors[1].quantization = None; m.supported_quantization.clear(); assert_eq!(audit(&m).unwrap().classification, Classification::Indeterminate); }
}
