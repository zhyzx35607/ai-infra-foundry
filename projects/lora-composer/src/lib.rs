//! Metadata validation and exact weighted composition of LoRA adapter factors.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterMetadata {
    pub schema_version: u32,
    pub adapter_id: String,
    pub base_model: BaseModelFingerprint,
    pub modules: BTreeMap<String, ModuleMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseModelFingerprint {
    pub architecture: String,
    pub algorithm: String,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleMetadata {
    pub input_dim: usize,
    pub output_dim: usize,
    pub rank: usize,
    pub alpha: f64,
    pub scaling: ScalingConvention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScalingConvention {
    AlphaOverRank,
    AlphaOverSqrtRank,
    DirectMultiplier,
}

impl ScalingConvention {
    pub fn effective_scale(self, alpha: f64, rank: usize) -> f64 {
        match self {
            Self::AlphaOverRank => alpha / rank as f64,
            Self::AlphaOverSqrtRank => alpha / (rank as f64).sqrt(),
            Self::DirectMultiplier => alpha,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub adapter_id: Option<String>,
    pub module: Option<String>,
    pub message: String,
    pub suggestion: String,
}

fn diagnostic(
    code: &str,
    adapter_id: Option<&str>,
    module: Option<&str>,
    message: String,
    suggestion: String,
) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity: Severity::Error,
        adapter_id: adapter_id.map(str::to_owned),
        module: module.map(str::to_owned),
        message,
        suggestion,
    }
}

pub fn validate_metadata(metadata: &AdapterMetadata) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if metadata.schema_version != SCHEMA_VERSION {
        out.push(diagnostic(
            "unsupported_schema_version",
            Some(&metadata.adapter_id),
            None,
            format!("schema version {} is unsupported", metadata.schema_version),
            format!("convert metadata to schema version {SCHEMA_VERSION}"),
        ));
    }
    if metadata.adapter_id.trim().is_empty() {
        out.push(diagnostic(
            "empty_adapter_id",
            Some(&metadata.adapter_id),
            None,
            "adapter_id must not be empty".into(),
            "assign a stable, non-empty adapter identifier".into(),
        ));
    }
    if metadata.base_model.architecture.trim().is_empty()
        || metadata.base_model.algorithm.trim().is_empty()
        || metadata.base_model.digest.trim().is_empty()
    {
        out.push(diagnostic(
            "invalid_base_fingerprint",
            Some(&metadata.adapter_id),
            None,
            "base model fingerprint fields must be non-empty".into(),
            "provide architecture, fingerprint algorithm, and digest".into(),
        ));
    }
    if metadata.modules.is_empty() {
        out.push(diagnostic(
            "no_target_modules",
            Some(&metadata.adapter_id),
            None,
            "adapter has no target modules".into(),
            "declare at least one target module".into(),
        ));
    }
    for (name, module) in &metadata.modules {
        if name.trim().is_empty()
            || module.input_dim == 0
            || module.output_dim == 0
            || module.rank == 0
        {
            out.push(diagnostic(
                "invalid_module_layout",
                Some(&metadata.adapter_id),
                Some(name),
                "module name and dimensions/rank must be non-empty and positive".into(),
                "set a module name and positive input_dim, output_dim, and rank".into(),
            ));
        }
        if !module.alpha.is_finite() {
            out.push(diagnostic(
                "invalid_scaling",
                Some(&metadata.adapter_id),
                Some(name),
                "alpha must be finite".into(),
                "provide a finite alpha value".into(),
            ));
        }
        if module.alpha < 0.0 {
            out.push(diagnostic(
                "negative_scaling",
                Some(&metadata.adapter_id),
                Some(name),
                "alpha must be non-negative".into(),
                "encode sign in the composition weight and keep alpha non-negative".into(),
            ));
        }
    }
    out
}

pub fn analyze_compatibility(adapters: &[AdapterMetadata]) -> Vec<Diagnostic> {
    if adapters.is_empty() {
        return vec![diagnostic(
            "no_adapters",
            None,
            None,
            "at least one adapter is required".into(),
            "provide one or more adapters".into(),
        )];
    }
    let mut out: Vec<_> = adapters.iter().flat_map(validate_metadata).collect();
    let reference = &adapters[0];
    for adapter in adapters.iter().skip(1) {
        if adapter.base_model != reference.base_model {
            out.push(diagnostic(
                "base_model_mismatch",
                Some(&adapter.adapter_id),
                None,
                format!(
                    "base fingerprint differs from adapter {}",
                    reference.adapter_id
                ),
                "use adapters trained from the same base-model fingerprint".into(),
            ));
        }
        let expected: BTreeSet<_> = reference.modules.keys().collect();
        let actual: BTreeSet<_> = adapter.modules.keys().collect();
        for name in expected.difference(&actual) {
            out.push(diagnostic(
                "missing_target_module",
                Some(&adapter.adapter_id),
                Some(name),
                format!(
                    "module is present in {} but absent here",
                    reference.adapter_id
                ),
                "add the module or compose only the explicitly selected shared module set".into(),
            ));
        }
        for name in actual.difference(&expected) {
            out.push(diagnostic(
                "extra_target_module",
                Some(&adapter.adapter_id),
                Some(name),
                format!("module is absent from {}", reference.adapter_id),
                "align target module sets or compose a shared subset".into(),
            ));
        }
        for name in expected.intersection(&actual) {
            let a = &reference.modules[*name];
            let b = &adapter.modules[*name];
            if a.input_dim != b.input_dim || a.output_dim != b.output_dim {
                out.push(diagnostic(
                    "module_dimension_mismatch",
                    Some(&adapter.adapter_id),
                    Some(name),
                    format!(
                        "module dimensions ({}, {}) differ from ({}, {})",
                        b.input_dim, b.output_dim, a.input_dim, a.output_dim
                    ),
                    "use adapters targeting the same module tensor shape".into(),
                ));
            }
            if a.scaling != b.scaling {
                let mut d = diagnostic("scaling_convention_mismatch", Some(&adapter.adapter_id), Some(name), format!("scaling convention {:?} differs from {:?}; both are normalized during composition", b.scaling, a.scaling), "verify each convention and alpha against the adapter's training configuration".into());
                d.severity = Severity::Warning;
                out.push(d);
            }
            if a.rank != b.rank {
                let mut d = diagnostic("rank_expansion", Some(&adapter.adapter_id), Some(name), format!("source rank {} differs from {}; exact concatenation expands the result rank", b.rank, a.rank), "account for the sum of source ranks in the composed adapter".into());
                d.severity = Severity::Warning;
                out.push(d);
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Factors {
    /// A has shape [rank, input_dim].
    pub a: Vec<f64>,
    /// B has shape [output_dim, rank].
    pub b: Vec<f64>,
    pub input_dim: usize,
    pub output_dim: usize,
    pub rank: usize,
}

impl Factors {
    pub fn validate(&self) -> Result<(), Error> {
        if self.rank == 0 || self.input_dim == 0 || self.output_dim == 0 {
            return Err(Error::InvalidLayout);
        }
        if self.a.len()
            != self
                .rank
                .checked_mul(self.input_dim)
                .ok_or(Error::InvalidLayout)?
            || self.b.len()
                != self
                    .output_dim
                    .checked_mul(self.rank)
                    .ok_or(Error::InvalidLayout)?
        {
            return Err(Error::InvalidLayout);
        }
        if self.a.iter().chain(&self.b).any(|v| !v.is_finite()) {
            return Err(Error::NonFiniteValue);
        }
        Ok(())
    }
    pub fn dense_update(&self, scale: f64) -> Result<Vec<f64>, Error> {
        self.validate()?;
        if !scale.is_finite() {
            return Err(Error::NonFiniteValue);
        }
        let mut result = vec![
            0.0;
            self.output_dim
                .checked_mul(self.input_dim)
                .ok_or(Error::InvalidLayout)?
        ];
        for o in 0..self.output_dim {
            for i in 0..self.input_dim {
                let mut sum = 0.0;
                for r in 0..self.rank {
                    sum += self.b[o * self.rank + r] * self.a[r * self.input_dim + i];
                }
                result[o * self.input_dim + i] = sum * scale;
            }
        }
        if result.iter().any(|v| !v.is_finite()) {
            return Err(Error::NonFiniteValue);
        }
        Ok(result)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdapterInput {
    pub metadata: AdapterMetadata,
    pub modules: BTreeMap<String, Factors>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeightedAdapter<'a> {
    pub adapter: &'a AdapterInput,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModuleCompositionMetadata {
    pub source_ranks: Vec<usize>,
    pub source_scales: Vec<f64>,
    pub weights: Vec<f64>,
    pub output_rank: usize,
    pub relative_frobenius_error: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComposedModule {
    pub factors: Factors,
    pub metadata: ModuleCompositionMetadata,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    InvalidLayout,
    NonFiniteValue,
    Incompatible(Vec<Diagnostic>),
    MissingFactors { adapter_id: String, module: String },
    RankOverflow,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLayout => write!(
                f,
                "factor dimensions do not match the declared positive rank and module shape"
            ),
            Self::NonFiniteValue => write!(f, "factors, scales, and weights must be finite"),
            Self::Incompatible(_) => write!(f, "adapter metadata is incompatible"),
            Self::MissingFactors { adapter_id, module } => {
                write!(f, "adapter {adapter_id} has no factors for module {module}")
            }
            Self::RankOverflow => write!(f, "composed rank overflow"),
        }
    }
}
impl std::error::Error for Error {}

pub fn compose_module(
    inputs: &[WeightedAdapter<'_>],
    module_name: &str,
) -> Result<ComposedModule, Error> {
    let mut diagnostics = analyze_compatibility(
        &inputs
            .iter()
            .map(|x| x.adapter.metadata.clone())
            .collect::<Vec<_>>(),
    );
    diagnostics.extend(
        inputs
            .iter()
            .flat_map(|x| analyze_factor_layouts(x.adapter)),
    );
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(Error::Incompatible(diagnostics));
    }
    if inputs.iter().any(|x| !x.weight.is_finite()) {
        return Err(Error::NonFiniteValue);
    }
    let mut rank = 0usize;
    let mut input_dim = None;
    let mut output_dim = None;
    let mut source_ranks = Vec::new();
    let mut scales = Vec::new();
    let mut dense_reference: Vec<f64> = Vec::new();
    let mut a = Vec::new();
    let mut b_rows: Vec<Vec<f64>> = Vec::new();
    for input in inputs {
        let metadata = input
            .adapter
            .metadata
            .modules
            .get(module_name)
            .ok_or_else(|| Error::MissingFactors {
                adapter_id: input.adapter.metadata.adapter_id.clone(),
                module: module_name.into(),
            })?;
        let factors =
            input
                .adapter
                .modules
                .get(module_name)
                .ok_or_else(|| Error::MissingFactors {
                    adapter_id: input.adapter.metadata.adapter_id.clone(),
                    module: module_name.into(),
                })?;
        factors.validate()?;
        if factors.rank != metadata.rank
            || factors.input_dim != metadata.input_dim
            || factors.output_dim != metadata.output_dim
        {
            return Err(Error::InvalidLayout);
        }
        if input_dim.is_some_and(|n| n != factors.input_dim)
            || output_dim.is_some_and(|n| n != factors.output_dim)
        {
            return Err(Error::InvalidLayout);
        }
        input_dim = Some(factors.input_dim);
        output_dim = Some(factors.output_dim);
        let new_rank = rank.checked_add(factors.rank).ok_or(Error::RankOverflow)?;
        let scale = metadata
            .scaling
            .effective_scale(metadata.alpha, metadata.rank);
        let weighted_scale = scale * input.weight;
        if !weighted_scale.is_finite() {
            return Err(Error::NonFiniteValue);
        }
        let dense = factors.dense_update(weighted_scale)?;
        if dense_reference.is_empty() {
            dense_reference = vec![0.0; dense.len()];
        }
        for (dst, value) in dense_reference.iter_mut().zip(dense) {
            *dst += value;
            if !dst.is_finite() {
                return Err(Error::NonFiniteValue);
            }
        }
        a.extend_from_slice(&factors.a);
        if b_rows.is_empty() {
            b_rows.resize_with(factors.output_dim, Vec::new);
        }
        for (o, row) in b_rows.iter_mut().enumerate() {
            for r in 0..factors.rank {
                row.push(factors.b[o * factors.rank + r] * weighted_scale);
            }
        }
        source_ranks.push(factors.rank);
        scales.push(scale);
        rank = new_rank;
    }
    if inputs.is_empty() {
        return Err(Error::Incompatible(vec![diagnostic(
            "no_adapters",
            None,
            None,
            "at least one adapter is required".into(),
            "provide one or more adapters".into(),
        )]));
    }
    let b = b_rows.into_iter().flatten().collect();
    let factors = Factors {
        a,
        b,
        input_dim: input_dim.ok_or(Error::InvalidLayout)?,
        output_dim: output_dim.ok_or(Error::InvalidLayout)?,
        rank,
    };
    let reconstructed = factors.dense_update(1.0)?;
    let diff_sq: f64 = reconstructed
        .iter()
        .zip(&dense_reference)
        .map(|(x, y)| (x - y).powi(2))
        .sum();
    let ref_sq: f64 = dense_reference.iter().map(|x| x * x).sum();
    if !diff_sq.is_finite() || !ref_sq.is_finite() {
        return Err(Error::NonFiniteValue);
    }
    let relative_error = if ref_sq == 0.0 {
        diff_sq.sqrt()
    } else {
        (diff_sq / ref_sq).sqrt()
    };
    if !relative_error.is_finite() {
        return Err(Error::NonFiniteValue);
    }
    Ok(ComposedModule {
        metadata: ModuleCompositionMetadata {
            source_ranks,
            source_scales: scales,
            weights: inputs.iter().map(|x| x.weight).collect(),
            output_rank: rank,
            relative_frobenius_error: relative_error,
        },
        factors,
    })
}

/// Checks that concrete factor tensors agree with their declared module layouts.
pub fn analyze_factor_layouts(adapter: &AdapterInput) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (name, declared) in &adapter.metadata.modules {
        match adapter.modules.get(name) {
            None => out.push(diagnostic("missing_factor_module", Some(&adapter.metadata.adapter_id), Some(name), "metadata declares this module but no factors were supplied".into(), "provide A and B factors for the declared module".into())),
            Some(factors) if factors.rank != declared.rank || factors.input_dim != declared.input_dim || factors.output_dim != declared.output_dim || factors.validate().is_err() => out.push(diagnostic("rank_layout_conflict", Some(&adapter.metadata.adapter_id), Some(name), format!("factor shape rank/dimensions ({}, {}, {}) conflict with metadata ({}, {}, {})", factors.rank, factors.input_dim, factors.output_dim, declared.rank, declared.input_dim, declared.output_dim), "regenerate factors or correct the declared module rank and dimensions".into())),
            Some(_) => {}
        }
    }
    for name in adapter
        .modules
        .keys()
        .filter(|name| !adapter.metadata.modules.contains_key(*name))
    {
        out.push(diagnostic(
            "undeclared_factor_module",
            Some(&adapter.metadata.adapter_id),
            Some(name),
            "factors are present for an undeclared module".into(),
            "declare the module in metadata or remove its factors".into(),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(id: &str, digest: &str, rank: usize, scaling: ScalingConvention) -> AdapterInput {
        let metadata = AdapterMetadata {
            schema_version: 1,
            adapter_id: id.into(),
            base_model: BaseModelFingerprint {
                architecture: "decoder".into(),
                algorithm: "sha256".into(),
                digest: digest.into(),
            },
            modules: BTreeMap::from([(
                "q_proj".into(),
                ModuleMetadata {
                    input_dim: 2,
                    output_dim: 2,
                    rank,
                    alpha: 2.0,
                    scaling,
                },
            )]),
        };
        let factors = Factors {
            a: vec![1.0; rank * 2],
            b: vec![0.5; 2 * rank],
            input_dim: 2,
            output_dim: 2,
            rank,
        };
        AdapterInput {
            metadata,
            modules: BTreeMap::from([("q_proj".into(), factors)]),
        }
    }
    #[test]
    fn concatenation_matches_weighted_dense_sum_across_ranks_and_conventions() {
        let a = input("a", "fingerprint", 1, ScalingConvention::AlphaOverRank);
        let b = input("b", "fingerprint", 2, ScalingConvention::AlphaOverSqrtRank);
        let result = compose_module(
            &[
                WeightedAdapter {
                    adapter: &a,
                    weight: 0.5,
                },
                WeightedAdapter {
                    adapter: &b,
                    weight: -0.25,
                },
            ],
            "q_proj",
        )
        .unwrap();
        assert_eq!(result.factors.rank, 3);
        assert!(result.metadata.relative_frobenius_error < 1e-14);
        assert_eq!(result.metadata.source_ranks, vec![1, 2]);
    }
    #[test]
    fn compatibility_reports_base_mismatch_and_rank_layout_conflict() {
        let a = input("a", "one", 1, ScalingConvention::AlphaOverRank);
        let b = input("b", "two", 2, ScalingConvention::AlphaOverRank);
        let codes: BTreeSet<_> = analyze_compatibility(&[a.metadata.clone(), b.metadata.clone()])
            .into_iter()
            .map(|d| d.code)
            .collect();
        assert!(codes.contains("base_model_mismatch"));
        let mut malformed = b.clone();
        malformed.modules.get_mut("q_proj").unwrap().rank = 1;
        let factor_codes: BTreeSet<_> = analyze_factor_layouts(&malformed)
            .into_iter()
            .map(|d| d.code)
            .collect();
        assert!(factor_codes.contains("rank_layout_conflict"));
        assert!(matches!(
            compose_module(
                &[
                    WeightedAdapter {
                        adapter: &a,
                        weight: 1.0
                    },
                    WeightedAdapter {
                        adapter: &malformed,
                        weight: 1.0
                    }
                ],
                "q_proj"
            ),
            Err(Error::Incompatible(_))
        ));
    }
    #[test]
    fn rejects_non_finite_weights_and_schema_versions() {
        let a = input("a", "fingerprint", 1, ScalingConvention::DirectMultiplier);
        assert!(matches!(
            compose_module(
                &[WeightedAdapter {
                    adapter: &a,
                    weight: f64::NAN
                }],
                "q_proj"
            ),
            Err(Error::NonFiniteValue)
        ));
        let mut unsupported = a.metadata;
        unsupported.schema_version += 1;
        assert!(validate_metadata(&unsupported)
            .iter()
            .any(|d| d.code == "unsupported_schema_version"));
    }
}
