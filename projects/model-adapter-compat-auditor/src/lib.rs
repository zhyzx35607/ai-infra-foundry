use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub base_model: ModelIdentity,
    pub adapter: Adapter,
    #[serde(default)]
    pub supported_quantization: Option<Vec<Quantization>>,
    #[serde(default)]
    pub supported_quantization_combinations: Option<Vec<QuantizationCombination>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelIdentity {
    pub identifier: String,
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub tensor_inventory_complete: bool,
    #[serde(default)]
    pub tensors: Vec<TensorMetadata>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Adapter {
    pub identifier: String,
    pub base_model_identifier: String,
    pub base_model_fingerprint: Option<String>,
    #[serde(default)]
    pub tensor_inventory_complete: bool,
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
pub enum TensorRole {
    Base,
    LoraA,
    LoraB,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Quantization {
    pub scheme: String,
    pub bits: u8,
    pub group_size: Option<u32>,
    pub scale_dtype: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuantizationCombination {
    pub base_model: Quantization,
    pub adapter: Quantization,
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
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, Serialize)]
pub struct AuditReport {
    pub schema_version: u32,
    pub classification: Classification,
    pub unknowns: Vec<String>,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Compatible,
    Incompatible,
    Indeterminate,
}

#[derive(Debug)]
pub struct AuditError(pub String);

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AuditError {}

fn valid_quantization(q: &Quantization) -> bool {
    matches!(q.bits, 2 | 3 | 4 | 8 | 16 | 32)
        && !q.scheme.trim().is_empty()
        && q.group_size != Some(0)
        && q.scale_dtype
            .as_ref()
            .is_none_or(|dtype| !dtype.trim().is_empty())
}

fn add_finding(
    findings: &mut Vec<Finding>,
    code: &str,
    severity: Severity,
    tensor: Option<String>,
    evidence: String,
    remediation: &str,
) {
    findings.push(Finding {
        code: code.to_owned(),
        severity,
        tensor,
        evidence,
        remediation: remediation.to_owned(),
    });
}

fn add_unknown(unknowns: &mut BTreeSet<String>, description: String) {
    unknowns.insert(description);
}

fn validate_tensor_metadata(
    tensors: &[TensorMetadata],
    label: &str,
    expected_role: Option<TensorRole>,
    findings: &mut Vec<Finding>,
) {
    let mut seen = BTreeSet::new();
    for tensor in tensors {
        if tensor.name.trim().is_empty() {
            add_finding(
                findings,
                "invalid_tensor_name",
                Severity::Error,
                Some(tensor.name.clone()),
                format!("{label} tensor name is empty or whitespace"),
                "Provide a non-empty tensor name using the exact serialized module path.",
            );
        } else if tensor.name.trim() != tensor.name {
            add_finding(
                findings,
                "invalid_tensor_name",
                Severity::Error,
                Some(tensor.name.clone()),
                format!("{label} tensor name contains leading or trailing whitespace"),
                "Remove surrounding whitespace and use the exact serialized module path.",
            );
        }
        if !seen.insert(tensor.name.as_str()) {
            add_finding(
                findings,
                "duplicate_tensor_name",
                Severity::Error,
                Some(tensor.name.clone()),
                format!(
                    "{label} inventory contains tensor {} more than once",
                    tensor.name
                ),
                "List each tensor exactly once in the inventory.",
            );
        }
        if tensor.shape.is_empty() || tensor.shape.contains(&0) {
            add_finding(
                findings,
                "invalid_tensor_shape",
                Severity::Error,
                Some(tensor.name.clone()),
                format!(
                    "{label} tensor {} has shape {:?}",
                    tensor.name, tensor.shape
                ),
                "Provide every tensor dimension as a positive integer.",
            );
        }
        if let Some(expected) = &expected_role {
            if &tensor.role != expected {
                add_finding(
                    findings,
                    "tensor_role_mismatch",
                    Severity::Error,
                    Some(tensor.name.clone()),
                    format!(
                        "{label} inventory expects role {expected:?} but tensor declares {:?}",
                        tensor.role
                    ),
                    "Use the role required for this tensor inventory.",
                );
            }
        }
    }
}

fn validate_quantization(
    tensors: &[TensorMetadata],
    supported: Option<&BTreeSet<Quantization>>,
    label: &str,
    findings: &mut Vec<Finding>,
    unknowns: &mut BTreeSet<String>,
) {
    for tensor in tensors {
        if let Some(quantization) = &tensor.quantization {
            if !valid_quantization(quantization) {
                add_finding(
                    findings,
                    "invalid_quantization_metadata",
                    Severity::Error,
                    Some(tensor.name.clone()),
                    format!(
                        "{label} tensor {} declares invalid quantization {quantization:?}",
                        tensor.name
                    ),
                    "Provide a supported bit width and valid quantization parameters.",
                );
            } else {
                match supported {
                    Some(supported) if !supported.contains(quantization) => add_finding(
                        findings,
                        "unsupported_quantization",
                        Severity::Error,
                        Some(tensor.name.clone()),
                        format!("{label} tensor {} uses quantization {quantization:?}, which is absent from supported_quantization", tensor.name),
                        "Declare this exact configuration as supported or use an accepted quantization format.",
                    ),
                    Some(_) => {}
                    None => add_unknown(
                        unknowns,
                        format!("quantization support for {label} tensor {} is unknown because supported_quantization is absent", tensor.name),
                    ),
                }
            }
        }
    }
}

pub fn audit(manifest: &Manifest) -> Result<AuditReport, AuditError> {
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(AuditError(format!(
            "unsupported schema_version {}",
            manifest.schema_version
        )));
    }

    let mut findings = Vec::new();
    let mut unknowns = BTreeSet::new();
    validate_tensor_metadata(
        &manifest.base_model.tensors,
        "base-model",
        Some(TensorRole::Base),
        &mut findings,
    );
    if !manifest.adapter.tensor_inventory_complete {
        add_unknown(
            &mut unknowns,
            "adapter tensor inventory is incomplete, so unlisted tensors and target coverage cannot be fully assessed".to_owned(),
        );
    }
    validate_tensor_metadata(&manifest.adapter.tensors, "adapter", None, &mut findings);

    for (label, identifier) in [
        ("base model", &manifest.base_model.identifier),
        ("adapter", &manifest.adapter.identifier),
        (
            "adapter base model",
            &manifest.adapter.base_model_identifier,
        ),
    ] {
        if identifier.trim().is_empty() || identifier.trim() != identifier {
            add_finding(
                &mut findings,
                "invalid_identifier",
                Severity::Error,
                None,
                format!("{label} identifier is empty or has surrounding whitespace"),
                "Provide a stable identifier without surrounding whitespace.",
            );
        }
    }
    for (label, fingerprint) in [
        ("base model", &manifest.base_model.fingerprint),
        (
            "adapter base model",
            &manifest.adapter.base_model_fingerprint,
        ),
    ] {
        if fingerprint
            .as_ref()
            .is_some_and(|value| value.trim().is_empty() || value.trim() != value)
        {
            add_finding(
                &mut findings,
                "invalid_fingerprint",
                Severity::Error,
                None,
                format!("{label} fingerprint is empty or has surrounding whitespace"),
                "Provide an exact fingerprint without surrounding whitespace or omit the unavailable fingerprint.",
            );
        }
    }

    if manifest.adapter.base_model_identifier != manifest.base_model.identifier {
        add_finding(
            &mut findings,
            "base_model_identifier_mismatch",
            Severity::Error,
            None,
            format!(
                "adapter declares base model {}; manifest declares {}",
                manifest.adapter.base_model_identifier, manifest.base_model.identifier
            ),
            "Use an adapter trained for this base-model identifier or correct the manifest.",
        );
    }

    match (
        &manifest.base_model.fingerprint,
        &manifest.adapter.base_model_fingerprint,
    ) {
        (Some(base), Some(adapter)) if base != adapter => add_finding(
            &mut findings,
            "base_model_fingerprint_mismatch",
            Severity::Error,
            None,
            format!("base fingerprint {base} differs from adapter fingerprint {adapter}"),
            "Select or rebuild the adapter against the exact base-model revision.",
        ),
        (Some(_), Some(_)) => {}
        (Some(_), None) | (None, Some(_)) => {
            add_unknown(
                &mut unknowns,
                "base-model fingerprint agreement is unknown because one fingerprint is absent"
                    .to_owned(),
            );
            add_finding(
                &mut findings,
                "fingerprint_unknown",
                Severity::Warning,
                None,
                "one base-model fingerprint is absent".to_owned(),
                "Provide matching cryptographic fingerprints for the base model and adapter.",
            );
        }
        (None, None) => {
            add_unknown(
                &mut unknowns,
                "base-model fingerprint agreement is unknown because both fingerprints are absent"
                    .to_owned(),
            );
            add_finding(
                &mut findings,
                "fingerprint_unknown",
                Severity::Warning,
                None,
                "both base-model fingerprints are absent".to_owned(),
                "Provide matching cryptographic fingerprints for the base model and adapter.",
            );
        }
    }

    let mut supported = BTreeSet::new();
    if let Some(configurations) = &manifest.supported_quantization {
        for quantization in configurations {
            if !valid_quantization(quantization) {
                add_finding(
                    &mut findings,
                    "invalid_quantization_policy",
                    Severity::Error,
                    None,
                    format!("supported_quantization contains invalid entry {quantization:?}"),
                    "Remove invalid entries and declare only complete, supported quantization configurations.",
                );
            }
            if !supported.insert(quantization.clone()) {
                add_finding(
                    &mut findings,
                    "duplicate_quantization_policy",
                    Severity::Warning,
                    None,
                    format!("supported_quantization repeats {quantization:?}"),
                    "List each supported quantization configuration once.",
                );
            }
        }
    }
    let mut supported_combinations = BTreeSet::new();
    if let Some(combinations) = &manifest.supported_quantization_combinations {
        for combination in combinations {
            let base_supported = manifest
                .supported_quantization
                .as_ref()
                .is_none_or(|_| supported.contains(&combination.base_model));
            let adapter_supported = manifest
                .supported_quantization
                .as_ref()
                .is_none_or(|_| supported.contains(&combination.adapter));
            if !valid_quantization(&combination.base_model)
                || !valid_quantization(&combination.adapter)
                || !base_supported
                || !adapter_supported
            {
                add_finding(
                    &mut findings,
                    "invalid_quantization_policy",
                    Severity::Error,
                    None,
                    format!("supported quantization combination {combination:?} contains an invalid or individually unsupported configuration"),
                    "Declare both valid configurations in supported_quantization before listing their combination.",
                );
            }
            if !supported_combinations.insert(combination.clone()) {
                add_finding(
                    &mut findings,
                    "duplicate_quantization_combination",
                    Severity::Warning,
                    None,
                    format!("supported quantization combinations repeat {combination:?}"),
                    "List each supported base/adapter quantization pair once.",
                );
            }
        }
    }
    validate_quantization(
        &manifest.base_model.tensors,
        manifest.supported_quantization.as_ref().map(|_| &supported),
        "base-model",
        &mut findings,
        &mut unknowns,
    );
    validate_quantization(
        &manifest.adapter.tensors,
        manifest.supported_quantization.as_ref().map(|_| &supported),
        "adapter",
        &mut findings,
        &mut unknowns,
    );

    let mut target_modules = BTreeSet::new();
    for module in &manifest.adapter.target_modules {
        if module.trim().is_empty() || module.trim() != module {
            add_finding(
                &mut findings,
                "invalid_target_module",
                Severity::Error,
                None,
                format!(
                    "target module declaration {module:?} is empty or has surrounding whitespace"
                ),
                "Declare each exact, non-empty base tensor name without surrounding whitespace.",
            );
        }
        if !target_modules.insert(module.as_str()) {
            add_finding(
                &mut findings,
                "invalid_target_module",
                Severity::Error,
                None,
                format!("target module {module:?} is declared more than once"),
                "Declare each target module exactly once.",
            );
        }
    }
    if manifest.adapter.target_modules.is_empty() {
        add_unknown(
            &mut unknowns,
            "target-module coverage is unknown because no target modules are declared".to_owned(),
        );
    }

    let base_by_name: BTreeMap<&str, &TensorMetadata> = manifest
        .base_model
        .tensors
        .iter()
        .map(|tensor| (tensor.name.as_str(), tensor))
        .collect();
    let mut pair_by_module: BTreeMap<&str, (Option<&TensorMetadata>, Option<&TensorMetadata>)> =
        BTreeMap::new();
    for tensor in &manifest.adapter.tensors {
        match tensor.role {
            TensorRole::Base => match base_by_name.get(tensor.name.as_str()) {
                Some(base) => {
                    add_finding(
                        &mut findings,
                        "extra_tensor",
                        Severity::Error,
                        Some(tensor.name.clone()),
                        format!("adapter inventory includes base-role tensor {} with shape {:?}", tensor.name, tensor.shape),
                        "Remove the base-role tensor from the adapter inventory and retain its metadata under base_model.tensors.",
                    );
                    if base.shape != tensor.shape {
                        add_finding(
                            &mut findings,
                            "shape_mismatch",
                            Severity::Error,
                            Some(tensor.name.clone()),
                            format!("base shape {:?}; adapter-declared base shape {:?}", base.shape, tensor.shape),
                            "Use metadata for the matching base-model tensor or remove the unrelated tensor.",
                        );
                    }
                }
                None if manifest.base_model.tensor_inventory_complete => add_finding(
                    &mut findings,
                    "extra_tensor",
                    Severity::Error,
                    Some(tensor.name.clone()),
                    "adapter declares a base tensor absent from the complete base-model inventory".to_owned(),
                    "Remove the unrelated tensor or use metadata for the matching base model.",
                ),
                None => add_unknown(
                    &mut unknowns,
                    format!("base-model membership of adapter tensor {} is unknown because the base-model inventory is incomplete", tensor.name),
                ),
            },
            TensorRole::LoraA | TensorRole::LoraB => {
                let suffix = if tensor.role == TensorRole::LoraA {
                    ".lora_A"
                } else {
                    ".lora_B"
                };
                if let Some(module) = tensor.name.strip_suffix(suffix) {
                    if !module.is_empty() {
                        let pair = pair_by_module.entry(module).or_default();
                        if tensor.role == TensorRole::LoraA {
                            pair.0 = Some(tensor);
                        } else {
                            pair.1 = Some(tensor);
                        }
                        if !target_modules.contains(module) {
                            add_finding(
                                &mut findings,
                                "undeclared_target_module",
                                Severity::Error,
                                Some(tensor.name.clone()),
                                format!("adapter tensor {} targets undeclared module {module}", tensor.name),
                                "Declare the exact module in target_modules or remove its adapter tensors.",
                            );
                        }
                    } else {
                        add_finding(
                            &mut findings,
                            "unrecognized_adapter_tensor_name",
                            Severity::Error,
                            Some(tensor.name.clone()),
                            format!("adapter tensor {} has no module prefix", tensor.name),
                            "Use canonical module.lora_A and module.lora_B tensor names.",
                        );
                    }
                } else {
                    add_finding(
                        &mut findings,
                        "unrecognized_adapter_tensor_name",
                        Severity::Error,
                        Some(tensor.name.clone()),
                        format!("adapter tensor {} does not end in {suffix}", tensor.name),
                        "Use canonical module.lora_A and module.lora_B tensor names.",
                    );
                }
            }
        }
    }

    for module in &manifest.adapter.target_modules {
        if !pair_by_module.contains_key(module.as_str()) {
            if manifest.adapter.tensor_inventory_complete {
                add_finding(
                    &mut findings,
                    "missing_target_module_tensors",
                    Severity::Error,
                    Some(module.clone()),
                    format!("target module {module} has no adapter tensors in the complete adapter inventory"),
                    "Add its LoRA factor pair or remove the incorrect target declaration.",
                );
            } else {
                add_unknown(
                    &mut unknowns,
                    format!("adapter coverage for target module {module} is unknown because its tensor inventory is incomplete"),
                );
            }
        }
    }

    for (module, (a, b)) in &pair_by_module {
        match (a, b) {
            (Some(a), Some(b)) => {
                if a.shape.len() != 2 || b.shape.len() != 2 {
                    add_finding(
                        &mut findings,
                        "rank_mismatch",
                        Severity::Error,
                        Some(format!("{}.lora_A / {}.lora_B", module, module)),
                        format!("LoRA factors must be rank-2 matrices; A has shape {:?} and B has shape {:?}", a.shape, b.shape),
                        "Export both LoRA factors as rank-2 matrices.",
                    );
                    continue;
                }
                if a.shape[0] != b.shape[1] {
                    add_finding(
                        &mut findings,
                        "rank_mismatch",
                        Severity::Error,
                        Some(format!("{}.lora_A / {}.lora_B", module, module)),
                        format!(
                            "A rank dimension {} differs from B rank dimension {}",
                            a.shape[0], b.shape[1]
                        ),
                        "Use LoRA factors with equal inner rank dimensions.",
                    );
                }
                match base_by_name.get(module) {
                    Some(base) if base.shape.len() == 2 => {
                        if a.shape[1] != base.shape[1] || b.shape[0] != base.shape[0] {
                            add_finding(
                                &mut findings,
                                "shape_mismatch",
                                Severity::Error,
                                Some((*module).to_owned()),
                                format!("base tensor {} has shape {:?}; LoRA factors {} and {} imply update shape [{}, {}]", base.name, base.shape, a.name, b.name, b.shape[0], a.shape[1]),
                                "Regenerate the adapter for the base tensor's input and output dimensions.",
                            );
                        }
                    }
                    Some(base) => add_unknown(
                        &mut unknowns,
                        format!("shape compatibility for module {module} is unknown because base tensor {} has rank {}, while this auditor supports matrix LoRA factors", base.name, base.shape.len()),
                    ),
                    None if manifest.base_model.tensor_inventory_complete => add_finding(
                        &mut findings,
                        "base_tensor_missing",
                        Severity::Error,
                        Some((*module).to_owned()),
                        format!("adapter target module {module} is absent from the complete base-model tensor inventory"),
                        "Use the exact base tensor name or provide metadata for the correct base model.",
                    ),
                    None => add_unknown(
                        &mut unknowns,
                        format!("base tensor metadata for module {module} is unavailable and the base-model inventory is incomplete"),
                    ),
                }
                match (&a.quantization, &b.quantization) {
                    (Some(qa), Some(qb)) if qa != qb => add_finding(
                        &mut findings,
                        "quantization_mismatch",
                        Severity::Error,
                        Some(format!("{}.lora_A / {}.lora_B", module, module)),
                        format!("LoRA factors {} and {} declare different quantization {qa:?} and {qb:?}", a.name, b.name),
                        "Use matching quantization configurations for both LoRA factors.",
                    ),
                    (Some(adapter_q), Some(_)) => match base_by_name
                        .get(module)
                        .and_then(|base| base.quantization.as_ref())
                    {
                        Some(base_q)
                            if manifest
                                .supported_quantization_combinations
                                .as_ref()
                                .is_some_and(|combinations| !combinations.contains(&QuantizationCombination {
                                    base_model: base_q.clone(),
                                    adapter: adapter_q.clone(),
                                })) => add_finding(
                            &mut findings,
                            "unsupported_quantization_combination",
                            Severity::Error,
                            Some((*module).to_owned()),
                            format!("base tensor {} uses {base_q:?} with adapter factors {} and {} using {adapter_q:?}, and this pair is not declared as supported", module, a.name, b.name),
                            "Declare this exact base/adapter quantization pair as supported or use an accepted combination.",
                        ),
                        Some(_) if manifest.supported_quantization_combinations.is_some() => {}
                        Some(_) => add_unknown(
                            &mut unknowns,
                            format!("quantization compatibility for module {module} is unknown because supported_quantization_combinations is absent"),
                        ),
                        None => add_unknown(
                            &mut unknowns,
                            format!("quantization compatibility for module {module} is unknown because base-tensor quantization is absent"),
                        ),
                    },
                    (None, _) | (_, None) => add_unknown(
                        &mut unknowns,
                        format!("quantization compatibility for module {module} is unknown because one or more base or LoRA factor quantization declarations are absent"),
                    ),
                }
            }
            (Some(tensor), None) | (None, Some(tensor)) => {
                if manifest.adapter.tensor_inventory_complete {
                    add_finding(
                        &mut findings,
                        "missing_tensor",
                        Severity::Error,
                        Some((*module).to_owned()),
                        format!("{} is present but its paired LoRA factor is missing from the complete adapter inventory", tensor.name),
                        "Include both lora_A and lora_B tensors for every target module.",
                    );
                } else {
                    add_unknown(
                        &mut unknowns,
                        format!("LoRA factor-pair completeness for module {module} is unknown because the adapter tensor inventory is incomplete"),
                    );
                }
            }
            (None, None) => {}
        }
    }

    if manifest.adapter.provenance.source.is_none()
        && manifest.adapter.provenance.revision.is_none()
        && manifest.adapter.provenance.artifact_digest.is_none()
    {
        add_finding(
            &mut findings,
            "provenance_unknown",
            Severity::Warning,
            None,
            "adapter provenance has no source, revision, or artifact digest".to_owned(),
            "Record a source, immutable revision, or artifact digest to identify the adapter artifact.",
        );
    }
    for (field, value) in [
        ("source", &manifest.adapter.provenance.source),
        ("revision", &manifest.adapter.provenance.revision),
        (
            "artifact_digest",
            &manifest.adapter.provenance.artifact_digest,
        ),
    ] {
        if value
            .as_ref()
            .is_some_and(|text| text.trim().is_empty() || text.trim() != text)
        {
            add_finding(
                &mut findings,
                "invalid_provenance",
                Severity::Warning,
                None,
                format!("adapter provenance {field} is empty or has surrounding whitespace"),
                "Provide a non-empty provenance identifier without surrounding whitespace or omit the unavailable field.",
            );
        }
    }

    findings.sort_by(|left, right| {
        (
            &left.code,
            &left.tensor,
            &left.severity,
            &left.evidence,
            &left.remediation,
        )
            .cmp(&(
                &right.code,
                &right.tensor,
                &right.severity,
                &right.evidence,
                &right.remediation,
            ))
    });
    let classification = if findings
        .iter()
        .any(|finding| finding.severity == Severity::Error)
    {
        Classification::Incompatible
    } else if !unknowns.is_empty() {
        Classification::Indeterminate
    } else {
        Classification::Compatible
    };
    Ok(AuditReport {
        schema_version: SCHEMA_VERSION,
        classification,
        unknowns: unknowns.into_iter().collect(),
        findings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        let quantization = Quantization {
            scheme: "int8".into(),
            bits: 8,
            group_size: None,
            scale_dtype: Some("f32".into()),
        };
        Manifest {
            schema_version: SCHEMA_VERSION,
            base_model: ModelIdentity {
                identifier: "model-a".into(),
                fingerprint: Some("sha256:base".into()),
                tensor_inventory_complete: true,
                tensors: vec![TensorMetadata {
                    name: "layer".into(),
                    shape: vec![8, 4],
                    role: TensorRole::Base,
                    quantization: Some(quantization.clone()),
                }],
            },
            adapter: Adapter {
                identifier: "adapter-a".into(),
                base_model_identifier: "model-a".into(),
                base_model_fingerprint: Some("sha256:base".into()),
                tensor_inventory_complete: true,
                tensors: vec![
                    TensorMetadata {
                        name: "layer.lora_A".into(),
                        shape: vec![2, 4],
                        role: TensorRole::LoraA,
                        quantization: Some(quantization.clone()),
                    },
                    TensorMetadata {
                        name: "layer.lora_B".into(),
                        shape: vec![8, 2],
                        role: TensorRole::LoraB,
                        quantization: Some(quantization.clone()),
                    },
                ],
                target_modules: vec!["layer".into()],
                provenance: Provenance {
                    source: Some("synthetic".into()),
                    revision: Some("r1".into()),
                    artifact_digest: Some("sha256:adapter".into()),
                },
            },
            supported_quantization: Some(vec![quantization.clone()]),
            supported_quantization_combinations: Some(vec![QuantizationCombination {
                base_model: quantization.clone(),
                adapter: quantization,
            }]),
        }
    }

    #[test]
    fn compatible_metadata_is_classified_compatible() {
        assert_eq!(
            audit(&sample()).unwrap().classification,
            Classification::Compatible
        );
    }

    #[test]
    fn detects_identity_and_dimension_mismatches() {
        let mut manifest = sample();
        manifest.adapter.base_model_fingerprint = Some("sha256:other".into());
        manifest.adapter.tensors[0].shape[0] = 3;
        manifest.adapter.tensors[1].shape[0] = 9;
        let report = audit(&manifest).unwrap();
        assert_eq!(report.classification, Classification::Incompatible);
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "base_model_fingerprint_mismatch"));
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "shape_mismatch"));
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "rank_mismatch"));
    }

    #[test]
    fn incomplete_metadata_is_indeterminate() {
        let mut manifest = sample();
        manifest.base_model.tensors.clear();
        manifest.base_model.tensor_inventory_complete = false;
        manifest.adapter.tensors[0].quantization = None;
        let report = audit(&manifest).unwrap();
        assert_eq!(report.classification, Classification::Indeterminate);
        assert!(report
            .unknowns
            .iter()
            .any(|unknown| unknown.contains("inventory is incomplete")));
        assert!(report
            .unknowns
            .iter()
            .any(|unknown| unknown.contains("quantization compatibility")));
    }

    #[test]
    fn partial_adapter_inventory_cannot_be_classified_compatible() {
        let mut manifest = sample();
        manifest.adapter.tensor_inventory_complete = false;
        let report = audit(&manifest).unwrap();
        assert_eq!(report.classification, Classification::Indeterminate);
        assert!(report
            .unknowns
            .iter()
            .any(|unknown| unknown.contains("adapter tensor inventory is incomplete")));
    }

    #[test]
    fn missing_quantization_policies_are_explicitly_unknown() {
        let mut manifest = sample();
        manifest.supported_quantization = None;
        manifest.supported_quantization_combinations = None;
        let report = audit(&manifest).unwrap();
        assert_eq!(report.classification, Classification::Indeterminate);
        assert!(report
            .unknowns
            .iter()
            .any(|unknown| unknown.contains("supported_quantization is absent")));
        assert!(report
            .unknowns
            .iter()
            .any(|unknown| unknown.contains("supported_quantization_combinations is absent")));
    }

    #[test]
    fn rejects_unlisted_quantization_pair() {
        let mut manifest = sample();
        manifest
            .supported_quantization_combinations
            .as_mut()
            .unwrap()
            .clear();
        let report = audit(&manifest).unwrap();
        assert_eq!(report.classification, Classification::Incompatible);
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "unsupported_quantization_combination"));
    }

    #[test]
    fn reports_missing_and_undeclared_adapter_tensors() {
        let mut manifest = sample();
        manifest.adapter.tensors.pop();
        manifest.adapter.tensors.push(TensorMetadata {
            name: "orphan.lora_A".into(),
            shape: vec![2, 4],
            role: TensorRole::LoraA,
            quantization: None,
        });
        let report = audit(&manifest).unwrap();
        assert_eq!(report.classification, Classification::Incompatible);
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "missing_tensor"));
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "undeclared_target_module"));
    }
}
