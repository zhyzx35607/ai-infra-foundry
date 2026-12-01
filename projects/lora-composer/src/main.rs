use lora_composer::{
    analyze_compatibility, analyze_factor_layouts, compose_module, AdapterInput, AdapterMetadata,
    BaseModelFingerprint, Factors, ModuleMetadata, ScalingConvention, WeightedAdapter,
};
use std::collections::BTreeMap;

fn adapter(id: &str, digest: &str, rank: usize, scaling: ScalingConvention) -> AdapterInput {
    let metadata = AdapterMetadata {
        schema_version: 1,
        adapter_id: id.into(),
        base_model: BaseModelFingerprint {
            architecture: "decoder-transformer".into(),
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
        a: (0..rank * 2).map(|i| (i + 1) as f64 / 4.0).collect(),
        b: (0..2 * rank).map(|i| (i + 1) as f64 / 5.0).collect(),
        input_dim: 2,
        output_dim: 2,
        rank,
    };
    AdapterInput {
        metadata,
        modules: BTreeMap::from([("q_proj".into(), factors)]),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("lora-composer [--scenario compatible|base-mismatch|rank-conflict]");
        return Ok(());
    }
    let scenario = args
        .iter()
        .position(|a| a == "--scenario")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        .unwrap_or("compatible");
    let left = adapter("style-a", "abc123", 1, ScalingConvention::AlphaOverRank);
    let right = match scenario {
        "compatible" => adapter("style-b", "abc123", 2, ScalingConvention::AlphaOverSqrtRank),
        "base-mismatch" => adapter("style-b", "different", 2, ScalingConvention::AlphaOverRank),
        "rank-conflict" => {
            let mut x = adapter("style-b", "abc123", 2, ScalingConvention::AlphaOverRank);
            x.modules.get_mut("q_proj").expect("q_proj exists").rank = 1;
            x
        }
        _ => return Err(format!("unknown scenario: {scenario}").into()),
    };
    let mut diagnostics = analyze_compatibility(&[left.metadata.clone(), right.metadata.clone()]);
    diagnostics.extend(analyze_factor_layouts(&left));
    diagnostics.extend(analyze_factor_layouts(&right));
    if diagnostics
        .iter()
        .any(|d| d.severity == lora_composer::Severity::Error)
        || scenario != "compatible"
    {
        println!("{}", serde_json::to_string_pretty(&diagnostics)?);
        return Ok(());
    }
    let composed = compose_module(
        &[
            WeightedAdapter {
                adapter: &left,
                weight: 0.75,
            },
            WeightedAdapter {
                adapter: &right,
                weight: -0.25,
            },
        ],
        "q_proj",
    )?;
    println!(
        "{}",
        serde_json::to_string_pretty(
            &serde_json::json!({"scenario": scenario, "module": "q_proj", "composition": composed.metadata, "factors": composed.factors, "diagnostics": diagnostics})
        )?
    );
    Ok(())
}
