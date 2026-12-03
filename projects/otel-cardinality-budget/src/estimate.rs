//! Deterministic metric-series cardinality estimation and attribute attribution.
use crate::otlp::{Attribute, ResourceMetrics};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Debug, Default)]
pub struct AttributeFilter {
    /// When set, only these attribute keys are included.
    pub include: Option<BTreeSet<String>>,
    /// Keys in this set are excluded even when they appear in `include`.
    pub exclude: BTreeSet<String>,
}

impl AttributeFilter {
    fn accepts(&self, key: &str) -> bool {
        !self.exclude.contains(key)
            && self
                .include
                .as_ref()
                .is_none_or(|included| included.contains(key))
    }
}

#[derive(Clone, Debug)]
pub struct EstimateConfig {
    pub resource_attributes: AttributeFilter,
    pub data_point_attributes: AttributeFilter,
    /// Maximum number of distinct values retained when projecting bucketing.
    /// Remaining values collapse into one deterministic `<other>` bucket.
    pub bucket_limit: usize,
    /// Maximum number of contributors in the report.
    pub top_n: usize,
    /// Optional series budget used to set `budget_exceeded`.
    pub budget: Option<usize>,
}

impl Default for EstimateConfig {
    fn default() -> Self {
        Self {
            resource_attributes: AttributeFilter::default(),
            data_point_attributes: AttributeFilter::default(),
            bucket_limit: 10,
            top_n: 10,
            budget: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct EstimateReport {
    pub series_count: usize,
    pub budget: Option<usize>,
    pub budget_exceeded: bool,
    pub contributors: Vec<Contributor>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Contributor {
    /// `resource` or `data_point`.
    pub source: String,
    pub attribute: String,
    pub distinct_values: usize,
    pub series_without_attribute: usize,
    pub reduction_without_attribute: usize,
    pub series_after_bucketing: usize,
    pub reduction_after_bucketing: usize,
}

/// Estimate distinct series and quantify the effect of removing or bucketing
/// each included attribute. A series identity consists of metric name, scope
/// name, filtered resource attributes, and filtered data-point attributes.
pub fn estimate(resources: &[ResourceMetrics], config: &EstimateConfig) -> EstimateReport {
    let rows = flatten(resources, config);
    let series_count = count_series(&rows, None, Projection::None);

    let mut value_frequencies: BTreeMap<Feature, BTreeMap<String, usize>> = BTreeMap::new();
    for row in &rows {
        for (feature, value) in &row.attributes {
            *value_frequencies
                .entry(feature.clone())
                .or_default()
                .entry(value.clone())
                .or_default() += 1;
        }
    }

    let mut contributors = Vec::with_capacity(value_frequencies.len());
    for (feature, frequencies) in value_frequencies {
        let without = count_series(&rows, Some(&feature), Projection::None);
        let projection = Projection::Bucket {
            feature: feature.clone(),
            retained: most_frequent_values(&frequencies, config.bucket_limit),
        };
        let bucketed = count_series(&rows, None, projection);
        contributors.push(Contributor {
            source: feature.source.label().to_owned(),
            attribute: feature.key,
            distinct_values: frequencies.len(),
            series_without_attribute: without,
            reduction_without_attribute: series_count.saturating_sub(without),
            series_after_bucketing: bucketed,
            reduction_after_bucketing: series_count.saturating_sub(bucketed),
        });
    }
    contributors.sort_by(|a, b| {
        b.reduction_without_attribute
            .cmp(&a.reduction_without_attribute)
            .then_with(|| {
                b.reduction_after_bucketing
                    .cmp(&a.reduction_after_bucketing)
            })
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.attribute.cmp(&b.attribute))
    });
    contributors.truncate(config.top_n);

    EstimateReport {
        series_count,
        budget: config.budget,
        budget_exceeded: config.budget.is_some_and(|budget| series_count > budget),
        contributors,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Feature {
    source: Source,
    key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Source {
    Resource,
    DataPoint,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::Resource => "resource",
            Self::DataPoint => "data_point",
        }
    }
}

#[derive(Clone, Debug)]
struct Row {
    metric: String,
    scope: Option<String>,
    attributes: Vec<(Feature, String)>,
}

fn flatten(resources: &[ResourceMetrics], config: &EstimateConfig) -> Vec<Row> {
    let mut rows = Vec::new();
    for resource in resources {
        let resource_attributes = accepted_attributes(
            &resource.resource_attributes,
            Source::Resource,
            &config.resource_attributes,
        );
        for scope in &resource.scopes {
            for metric in &scope.metrics {
                for point in &metric.data_points {
                    let mut attributes = resource_attributes.clone();
                    attributes.extend(accepted_attributes(
                        &point.attributes,
                        Source::DataPoint,
                        &config.data_point_attributes,
                    ));
                    attributes.sort_by(|a, b| a.0.cmp(&b.0));
                    // Duplicate keys can occur in malformed/noncanonical input structs.
                    // Match OTLP's last-value-wins behavior deterministically.
                    let mut deduped = Vec::with_capacity(attributes.len());
                    for (feature, value) in attributes {
                        if deduped.last().is_some_and(|(prior, _)| prior == &feature) {
                            deduped.pop();
                        }
                        deduped.push((feature, value));
                    }
                    rows.push(Row {
                        metric: metric.name.clone(),
                        scope: scope.scope_name.clone(),
                        attributes: deduped,
                    });
                }
            }
        }
    }
    rows
}

fn accepted_attributes(
    attributes: &[Attribute],
    source: Source,
    filter: &AttributeFilter,
) -> Vec<(Feature, String)> {
    attributes
        .iter()
        .filter(|attribute| filter.accepts(&attribute.key))
        .map(|attribute| {
            (
                Feature {
                    source,
                    key: attribute.key.clone(),
                },
                attribute.value.clone(),
            )
        })
        .collect()
}

enum Projection {
    None,
    Bucket {
        feature: Feature,
        retained: BTreeSet<String>,
    },
}

fn count_series(rows: &[Row], omitted: Option<&Feature>, projection: Projection) -> usize {
    let mut keys = HashSet::with_capacity(rows.len());
    for row in rows {
        let attributes = row
            .attributes
            .iter()
            .filter(|(feature, _)| omitted != Some(feature))
            .map(|(feature, value)| {
                let value = match &projection {
                    Projection::Bucket {
                        feature: bucket_feature,
                        retained,
                    } if feature == bucket_feature && !retained.contains(value) => {
                        BucketValue::Other
                    }
                    _ => BucketValue::Raw(value.as_str()),
                };
                (feature, value)
            })
            .collect::<Vec<_>>();
        keys.insert((row.metric.as_str(), row.scope.as_deref(), attributes));
    }
    keys.len()
}

#[derive(Hash, PartialEq, Eq)]
enum BucketValue<'a> {
    Raw(&'a str),
    Other,
}

fn most_frequent_values(frequencies: &BTreeMap<String, usize>, limit: usize) -> BTreeSet<String> {
    let mut values: Vec<_> = frequencies.iter().collect();
    values.sort_by(|(value_a, count_a), (value_b, count_b)| {
        count_b.cmp(count_a).then_with(|| value_a.cmp(value_b))
    });
    values
        .into_iter()
        .take(limit)
        .map(|(value, _)| value.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp::{DataPoint, Metric, ScopeMetrics};

    fn attribute(key: &str, value: &str) -> Attribute {
        Attribute {
            key: key.to_owned(),
            value: serde_json::to_string(value).unwrap(),
        }
    }

    fn metric_with_points(points: Vec<DataPoint>) -> Metric {
        Metric {
            name: "requests".to_owned(),
            data_points: points,
        }
    }

    fn data_point(attributes: Vec<Attribute>) -> DataPoint {
        DataPoint { attributes }
    }

    fn resources_with_metric(
        resource_attributes: Vec<Attribute>,
        points: Vec<DataPoint>,
    ) -> Vec<ResourceMetrics> {
        vec![ResourceMetrics {
            resource_attributes,
            scopes: vec![ScopeMetrics {
                scope_name: Some("instrumentation".to_owned()),
                metrics: vec![metric_with_points(points)],
            }],
        }]
    }

    #[test]
    fn attributes_explain_series_growth_and_bucketing_is_deterministic() {
        let points = ["\"a\"", "\"a\"", "\"b\"", "\"b\"", "\"c\"", "\"c\""]
            .into_iter()
            .map(|value| DataPoint {
                attributes: vec![Attribute {
                    key: "user.id".to_owned(),
                    value: value.to_owned(),
                }],
            })
            .collect();
        let input = [ResourceMetrics {
            resource_attributes: vec![Attribute {
                key: "service.name".to_owned(),
                value: "\"api\"".to_owned(),
            }],
            scopes: vec![ScopeMetrics {
                scope_name: Some("instrumentation".to_owned()),
                metrics: vec![Metric {
                    name: "requests".to_owned(),
                    data_points: points,
                }],
            }],
        }];
        let config = EstimateConfig {
            bucket_limit: 1,
            budget: Some(4),
            ..EstimateConfig::default()
        };

        let report = estimate(&input, &config);
        assert_eq!(report.series_count, 3);
        assert!(!report.budget_exceeded);
        let user_id = report
            .contributors
            .iter()
            .find(|contributor| contributor.attribute == "user.id")
            .unwrap();
        assert_eq!(user_id.source, "data_point");
        assert_eq!(user_id.distinct_values, 3);
        assert_eq!(user_id.series_without_attribute, 1);
        assert_eq!(user_id.series_after_bucketing, 2);
        assert_eq!(user_id.reduction_after_bucketing, 1);
        assert_eq!(report, estimate(&input, &config));
    }

    #[test]
    fn resource_and_data_point_attributes_are_attributed_independently() {
        let input = vec![
            ResourceMetrics {
                resource_attributes: vec![attribute("region", "west")],
                scopes: vec![ScopeMetrics {
                    scope_name: Some("instrumentation".to_owned()),
                    metrics: vec![metric_with_points(vec![
                        data_point(vec![attribute("region", "one")]),
                        data_point(vec![attribute("region", "two")]),
                    ])],
                }],
            },
            ResourceMetrics {
                resource_attributes: vec![attribute("region", "east")],
                scopes: vec![ScopeMetrics {
                    scope_name: Some("instrumentation".to_owned()),
                    metrics: vec![metric_with_points(vec![
                        data_point(vec![attribute("region", "one")]),
                        data_point(vec![attribute("region", "two")]),
                    ])],
                }],
            },
        ];

        let report = estimate(&input, &EstimateConfig::default());

        assert_eq!(report.series_count, 4);
        let resource = report
            .contributors
            .iter()
            .find(|item| item.source == "resource" && item.attribute == "region")
            .unwrap();
        let data_point = report
            .contributors
            .iter()
            .find(|item| item.source == "data_point" && item.attribute == "region")
            .unwrap();
        assert_eq!(resource.distinct_values, 2);
        assert_eq!(resource.series_without_attribute, 2);
        assert_eq!(data_point.distinct_values, 2);
        assert_eq!(data_point.series_without_attribute, 2);
    }

    #[test]
    fn filters_resolve_include_and_exclude_before_attribution() {
        let input = resources_with_metric(
            Vec::new(),
            vec![
                data_point(vec![attribute("kept", "a"), attribute("removed", "1")]),
                data_point(vec![attribute("kept", "b"), attribute("removed", "2")]),
            ],
        );
        let config = EstimateConfig {
            data_point_attributes: AttributeFilter {
                include: Some(BTreeSet::from(["kept".to_owned(), "removed".to_owned()])),
                exclude: BTreeSet::from(["removed".to_owned()]),
            },
            ..EstimateConfig::default()
        };

        let report = estimate(&input, &config);

        assert_eq!(report.series_count, 2);
        assert_eq!(report.contributors.len(), 1);
        assert_eq!(report.contributors[0].attribute, "kept");
        assert_eq!(report.contributors[0].series_without_attribute, 1);
    }

    #[test]
    fn duplicate_keys_use_the_last_value_and_zero_bucket_limit_collapses_values() {
        let input = resources_with_metric(
            Vec::new(),
            vec![
                data_point(vec![attribute("user", "ignored"), attribute("user", "a")]),
                data_point(vec![attribute("user", "ignored"), attribute("user", "b")]),
            ],
        );
        let config = EstimateConfig {
            bucket_limit: 0,
            ..EstimateConfig::default()
        };

        let report = estimate(&input, &config);

        assert_eq!(report.series_count, 2);
        let user = &report.contributors[0];
        assert_eq!(user.distinct_values, 2);
        assert_eq!(user.series_without_attribute, 1);
        assert_eq!(user.series_after_bucketing, 1);
        assert_eq!(user.reduction_after_bucketing, 1);
    }
}
