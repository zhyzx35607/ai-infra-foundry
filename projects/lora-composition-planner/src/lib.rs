use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema_version: u32,
    pub name: String,
    pub base_model: String,
    pub scaling: Scaling,
    pub targets: BTreeMap<String, Target>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scaling {
    AlphaOverRank,
    AlphaOverSqrtRank,
    Alpha,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Target {
    pub rank: u64,
    pub alpha: u64,
    pub in_features: u64,
    pub out_features: u64,
}

impl Manifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!(
                "unsupported schema_version {}; expected 1",
                self.schema_version
            ));
        }
        if self.name.trim().is_empty() || self.base_model.trim().is_empty() {
            return Err("name and base_model must not be empty".into());
        }
        if self.targets.is_empty() {
            return Err("targets must not be empty".into());
        }
        for (module, t) in &self.targets {
            if module.trim().is_empty() {
                return Err("target module names must not be empty".into());
            }
            if t.rank == 0 || t.alpha == 0 || t.in_features == 0 || t.out_features == 0 {
                return Err(format!(
                    "{module}: rank, alpha, in_features, and out_features must be positive"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Composable,
    Conditional,
    Conflict,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PairAnalysis {
    pub classification: Classification,
    pub diagnostics: Vec<String>,
}

pub fn analyze(a: &Manifest, b: &Manifest) -> PairAnalysis {
    let mut diagnostics = Vec::new();
    if a.base_model != b.base_model {
        diagnostics.push(format!(
            "base model mismatch: {:?} vs {:?}",
            a.base_model, b.base_model
        ));
    }
    let shared: Vec<_> = a
        .targets
        .keys()
        .filter(|k| b.targets.contains_key(*k))
        .collect();
    if shared.is_empty() {
        diagnostics
            .push("no shared target modules; composition requires target intersection".into());
    }
    for module in &shared {
        let x = &a.targets[*module];
        let y = &b.targets[*module];
        if x.in_features != y.in_features || x.out_features != y.out_features {
            diagnostics.push(format!(
                "{module}: dimension mismatch ({}x{} vs {}x{})",
                x.in_features, x.out_features, y.in_features, y.out_features
            ));
        } else if a.scaling != b.scaling {
            diagnostics.push(format!(
                "{module}: scaling conventions differ; normalize each adapter before summing"
            ));
        }
    }
    let hard = a.base_model != b.base_model
        || shared.iter().any(|m| {
            let x = &a.targets[*m];
            let y = &b.targets[*m];
            x.in_features != y.in_features || x.out_features != y.out_features
        });
    let conditional = shared.is_empty()
        || shared.iter().any(|m| {
            a.scaling != b.scaling
                && a.targets[*m].in_features == b.targets[*m].in_features
                && a.targets[*m].out_features == b.targets[*m].out_features
        });
    if diagnostics.is_empty() {
        diagnostics.push("matching base model, modules, dimensions, and scaling".into());
    }
    PairAnalysis {
        classification: if hard {
            Classification::Conflict
        } else if conditional {
            Classification::Conditional
        } else {
            Classification::Composable
        },
        diagnostics,
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModulePlan {
    pub module: String,
    pub adapters: Vec<String>,
    pub source_parameters: u64,
    pub composed_rank: u64,
    pub dense_parameters: u64,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MergePlan {
    pub schema_version: u32,
    pub base_model: String,
    pub modules: Vec<ModulePlan>,
    pub total_source_parameters: u64,
    pub total_dense_parameters: u64,
    pub estimated_memory_bytes: u64,
}

pub fn plan(manifests: &[Manifest], bytes_per_parameter: u64) -> Result<MergePlan, String> {
    if manifests.is_empty() {
        return Err("at least one manifest is required".into());
    }
    for m in manifests {
        m.validate()?;
    }
    let base = &manifests[0].base_model;
    let mut names = BTreeSet::new();
    for m in manifests {
        if &m.base_model != base {
            return Err(format!(
                "base model mismatch: {:?} vs {:?}",
                base, m.base_model
            ));
        }
        if !names.insert(m.name.clone()) {
            return Err(format!("duplicate adapter name {:?}", m.name));
        }
    }
    let mut grouped: BTreeMap<String, Vec<(&Manifest, &Target)>> = BTreeMap::new();
    for m in manifests {
        for (module, target) in &m.targets {
            grouped.entry(module.clone()).or_default().push((m, target));
        }
    }
    let mut modules = Vec::new();
    let mut source = 0u64;
    let mut dense = 0u64;
    for (module, entries) in grouped {
        let first = entries[0].1;
        if entries.iter().any(|(_, t)| {
            t.in_features != first.in_features || t.out_features != first.out_features
        }) {
            return Err(format!("{module}: incompatible dimensions"));
        }
        let mut params = 0u64;
        let mut rank = 0u64;
        let mut adapters = Vec::new();
        for (m, t) in entries {
            let p = t
                .rank
                .checked_mul(
                    t.in_features
                        .checked_add(t.out_features)
                        .ok_or("parameter estimate overflow")?,
                )
                .ok_or("parameter estimate overflow")?;
            params = params.checked_add(p).ok_or("parameter estimate overflow")?;
            rank = rank.checked_add(t.rank).ok_or("rank estimate overflow")?;
            adapters.push(m.name.clone());
        }
        adapters.sort();
        let dp = rank
            .checked_mul(
                first
                    .in_features
                    .checked_add(first.out_features)
                    .ok_or("dense estimate overflow")?,
            )
            .ok_or("dense estimate overflow")?;
        source = source
            .checked_add(params)
            .ok_or("total parameter estimate overflow")?;
        dense = dense
            .checked_add(dp)
            .ok_or("total dense estimate overflow")?;
        modules.push(ModulePlan {
            module,
            adapters,
            source_parameters: params,
            composed_rank: rank,
            dense_parameters: dp,
        });
    }
    let memory = dense
        .checked_mul(bytes_per_parameter)
        .ok_or("memory estimate overflow")?;
    Ok(MergePlan {
        schema_version: 1,
        base_model: base.clone(),
        modules,
        total_source_parameters: source,
        total_dense_parameters: dense,
        estimated_memory_bytes: memory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(name: &str, base: &str, rank: u64) -> Manifest {
        Manifest {
            schema_version: 1,
            name: name.into(),
            base_model: base.into(),
            scaling: Scaling::AlphaOverRank,
            targets: BTreeMap::from([(
                "q_proj".into(),
                Target {
                    rank,
                    alpha: rank,
                    in_features: 8,
                    out_features: 16,
                },
            )]),
        }
    }
    #[test]
    fn compatibility_and_estimates_are_checked() {
        let a = m("a", "model", 2);
        let b = m("b", "model", 3);
        assert_eq!(analyze(&a, &b).classification, Classification::Composable);
        let p = plan(&[a.clone(), b.clone()], 2).unwrap();
        assert_eq!(
            (
                p.total_source_parameters,
                p.total_dense_parameters,
                p.estimated_memory_bytes
            ),
            (120, 120, 240)
        );
        assert!(plan(&[a.clone(), m("c", "other", 1)], 1)
            .unwrap_err()
            .contains("base model mismatch"));
        assert!(plan(&[a], u64::MAX)
            .unwrap_err()
            .contains("memory estimate overflow"));
    }
}
