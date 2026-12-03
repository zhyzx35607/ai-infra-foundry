//! ABI-aware layout analysis for bounded declarative binary record schemas.

pub mod json;
pub mod layout;
pub mod schema;

use layout::{compare_layouts, layout_record, Diagnostic, FieldDifference, RecordLayout};
use schema::{Endianness, Schema};

#[derive(Debug, Clone)]
pub struct ProfileLayout {
    pub name: String,
    pub endianness: Endianness,
    pub packing: Option<u64>,
    pub max_alignment: Option<u64>,
    pub padding_bytes: u64,
    pub layout: RecordLayout,
}

#[derive(Debug, Clone)]
pub struct ProfileComparison {
    pub left_profile: String,
    pub right_profile: String,
    pub differences: Vec<FieldDifference>,
}

#[derive(Debug, Clone)]
pub struct AnalysisReport {
    pub record: String,
    pub layouts: Vec<ProfileLayout>,
    pub comparisons: Vec<ProfileComparison>,
}

/// Analyze the requested profiles in their supplied order. Callers that use
/// schema map order get deterministic output; each pair is compared once.
pub fn analyze(
    schema: &Schema,
    record_name: &str,
    profile_names: &[String],
) -> Result<AnalysisReport, Vec<Diagnostic>> {
    let mut layouts = Vec::with_capacity(profile_names.len());
    for name in profile_names {
        let layout = layout_record(schema, record_name, name)?;
        let profile = schema.profiles.get(name).ok_or_else(|| {
            vec![Diagnostic {
                code: "unknown_profile".to_owned(),
                message: format!("profile `{name}` is not defined"),
                record: Some(record_name.to_owned()),
                field: None,
            }]
        })?;
        let padding_bytes = padding_cost(&layout);
        layouts.push(ProfileLayout {
            name: name.clone(),
            endianness: profile.endianness,
            packing: profile.packing,
            max_alignment: profile.max_alignment,
            padding_bytes,
            layout,
        });
    }

    let mut comparisons = Vec::new();
    for left in 0..layouts.len() {
        for right in (left + 1)..layouts.len() {
            comparisons.push(ProfileComparison {
                left_profile: layouts[left].name.clone(),
                right_profile: layouts[right].name.clone(),
                differences: compare_layouts(&layouts[left].layout, &layouts[right].layout),
            });
        }
    }

    Ok(AnalysisReport {
        record: record_name.to_owned(),
        layouts,
        comparisons,
    })
}

fn padding_cost(layout: &RecordLayout) -> u64 {
    let local = layout.padding.iter().fold(0_u64, |total, range| {
        total.saturating_add(range.size.saturating_mul(range.repeat_count.unwrap_or(1)))
    });
    layout.fields.iter().fold(local, |total, field| {
        let nested = field
            .nested
            .as_deref()
            .map(padding_cost)
            .unwrap_or_default()
            .saturating_mul(field.count);
        total.saturating_add(nested)
    })
}
