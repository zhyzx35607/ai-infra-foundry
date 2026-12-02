use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{BufRead, Read};

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_INPUT_BYTES: usize = 64 * 1_048_576;
pub const MAX_RECORDS: usize = 100_000;
pub const MAX_QUERIES: usize = 20_000;
pub const MAX_PASSAGES_PER_QUERY: usize = 10_000;
pub const MAX_FACETS_PER_QUERY: usize = 512;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Query {
        id: String,
        text: String,
        #[serde(default)]
        cluster: String,
        #[serde(default)]
        facets: Vec<String>,
    },
    Passage {
        query_id: String,
        passage_id: String,
        rank: usize,
    },
    Judgment {
        query_id: String,
        passage_id: String,
        relevant: bool,
        #[serde(default)]
        facets: Vec<String>,
    },
    Baseline {
        query_id: String,
        recall_at_k: f64,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct QueryMetrics {
    pub query_id: String,
    pub cluster: String,
    pub retrieved: usize,
    pub relevant_total: usize,
    pub recall_at_k: f64,
    pub reciprocal_rank: f64,
    pub facet_coverage: f64,
    pub covered_facets: Vec<String>,
    pub missing_facets: Vec<String>,
    pub redundancy: f64,
    pub redundant_passages: usize,
    pub regression: Option<f64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct ClusterMetrics {
    pub cluster: String,
    pub query_count: usize,
    pub mean_recall_at_k: f64,
    pub mean_reciprocal_rank: f64,
    pub mean_facet_coverage: f64,
    pub mean_redundancy: f64,
    pub mean_regression: Option<f64>,
    pub missing_facets: BTreeMap<String, usize>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub k: usize,
    pub queries: Vec<QueryMetrics>,
    pub clusters: Vec<ClusterMetrics>,
    pub gap_ranking: Vec<String>,
    pub regression_ranking: Vec<String>,
}
#[derive(Debug)]
pub struct AnalyzerError(String);
impl fmt::Display for AnalyzerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AnalyzerError {}
fn err(message: impl Into<String>) -> AnalyzerError {
    AnalyzerError(message.into())
}

pub fn read_jsonl<R: BufRead>(mut reader: R) -> Result<Vec<Record>, AnalyzerError> {
    let mut records = Vec::new();
    let mut line_number = 0usize;
    loop {
        let mut line = Vec::new();
        loop {
            let available = reader
                .fill_buf()
                .map_err(|e| err(format!("line {}: {e}", line_number + 1)))?;
            if available.is_empty() {
                break;
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let count = newline.map_or(available.len(), |index| index + 1);
            if line.len() + count > MAX_LINE_BYTES + 1 {
                return Err(err(format!("line {} exceeds byte limit", line_number + 1)));
            }
            line.extend_from_slice(&available[..count]);
            reader.consume(count);
            if newline.is_some() {
                break;
            }
        }
        if line.is_empty() {
            break;
        }
        line_number += 1;
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.len() > MAX_LINE_BYTES {
            return Err(err(format!("line {line_number} exceeds byte limit")));
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if records.len() == MAX_RECORDS {
            return Err(err("record limit exceeded"));
        }
        records.push(
            serde_json::from_slice(&line).map_err(|e| err(format!("line {line_number}: {e}")))?,
        );
    }
    Ok(records)
}

pub fn analyze<R: Read>(reader: R, k: usize) -> Result<Report, AnalyzerError> {
    if k == 0 {
        return Err(err("k must be positive"));
    }
    analyze_records(read_jsonl(std::io::BufReader::new(reader))?, k)
}

pub fn analyze_records(records: Vec<Record>, k: usize) -> Result<Report, AnalyzerError> {
    if k == 0 {
        return Err(err("k must be positive"));
    }
    if records.len() > MAX_RECORDS {
        return Err(err("record limit exceeded"));
    }
    let mut query_map: BTreeMap<String, (String, String, BTreeSet<String>)> = BTreeMap::new();
    let mut passages: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let mut judgments: BTreeMap<String, BTreeMap<String, (bool, Vec<String>)>> = BTreeMap::new();
    let mut baselines = BTreeMap::new();
    for record in records {
        match record {
            Record::Query {
                id,
                text,
                cluster,
                facets,
            } => {
                if id.is_empty()
                    || id.len() > 256
                    || text.len() > MAX_LINE_BYTES
                    || cluster.len() > 256
                    || facets.len() > MAX_FACETS_PER_QUERY
                    || facets.iter().any(|f| f.is_empty() || f.len() > 256)
                {
                    return Err(err("query fields exceed bounds"));
                }
                let facet_count = facets.len();
                let set: BTreeSet<_> = facets.into_iter().collect();
                if set.len() != facet_count {
                    return Err(err("query facets must be unique"));
                }
                if query_map.insert(id, (text, cluster, set)).is_some() {
                    return Err(err("duplicate query id"));
                }
            }
            Record::Passage {
                query_id,
                passage_id,
                rank,
            } => {
                if passage_id.is_empty() || passage_id.len() > 256 || rank == 0 {
                    return Err(err("invalid passage id or rank"));
                }
                let ranks = passages.entry(query_id).or_default();
                if ranks.len() >= MAX_PASSAGES_PER_QUERY && !ranks.contains_key(&passage_id) {
                    return Err(err("passage limit per query exceeded"));
                }
                if ranks.insert(passage_id, rank).is_some() {
                    return Err(err("duplicate retrieved passage for query"));
                }
            }
            Record::Judgment {
                query_id,
                passage_id,
                relevant,
                facets,
            } => {
                if passage_id.is_empty() || passage_id.len() > 256 {
                    return Err(err("invalid judgment passage id"));
                }
                if facets.len() > MAX_FACETS_PER_QUERY
                    || facets
                        .iter()
                        .any(|facet| facet.is_empty() || facet.len() > 256)
                {
                    return Err(err("judgment facets exceed bounds"));
                }
                if judgments
                    .entry(query_id)
                    .or_default()
                    .insert(passage_id, (relevant, facets))
                    .is_some()
                {
                    return Err(err("duplicate relevance judgment"));
                }
            }
            Record::Baseline {
                query_id,
                recall_at_k,
            } => {
                if !recall_at_k.is_finite() || !(0.0..=1.0).contains(&recall_at_k) {
                    return Err(err("baseline recall must be between 0 and 1"));
                }
                if baselines.insert(query_id, recall_at_k).is_some() {
                    return Err(err("duplicate baseline"));
                }
            }
        }
    }
    if query_map.len() > MAX_QUERIES {
        return Err(err("query limit exceeded"));
    }
    if passages
        .keys()
        .chain(judgments.keys())
        .chain(baselines.keys())
        .any(|id| !query_map.contains_key(id))
    {
        return Err(err("record references unknown query"));
    }
    let mut queries = Vec::new();
    for (id, (_, cluster, facets)) in &query_map {
        let retrieved = passages.get(id).cloned().unwrap_or_default();
        let judged = judgments.get(id).cloned().unwrap_or_default();
        let relevant_total = judged.values().filter(|(relevant, _)| *relevant).count();
        let mut ranked: Vec<_> = retrieved.iter().collect();
        ranked.sort_by(|a, b| a.1.cmp(b.1).then_with(|| a.0.cmp(b.0)));
        let top: Vec<_> = ranked.iter().take(k).collect();
        let found = top
            .iter()
            .filter(|(pid, _)| judged.get(*pid).map(|j| j.0).unwrap_or(false))
            .count();
        let reciprocal_rank = ranked
            .iter()
            .find(|(pid, _)| judged.get(*pid).map(|j| j.0).unwrap_or(false))
            .map(|(_, rank)| 1.0 / **rank as f64)
            .unwrap_or(0.0);
        let mut evidence_facets = BTreeSet::new();
        let mut evidence_passages = 0usize;
        let mut redundant_passages = 0usize;
        for (passage_id, _) in &top {
            if let Some((true, passage_facets)) = judged.get(*passage_id) {
                if !passage_facets.is_empty() {
                    evidence_passages += 1;
                    if passage_facets
                        .iter()
                        .all(|facet| evidence_facets.contains(facet))
                    {
                        redundant_passages += 1;
                    }
                    evidence_facets.extend(passage_facets.iter().cloned());
                }
            }
        }
        let covered: BTreeSet<String> = top
            .iter()
            .filter(|(pid, _)| judged.get(*pid).map(|j| j.0).unwrap_or(false))
            .flat_map(|(pid, _)| {
                judged
                    .get(*pid)
                    .into_iter()
                    .flat_map(|j| j.1.iter().cloned())
            })
            .collect();
        let covered_facets: Vec<_> = facets.intersection(&covered).cloned().collect();
        let missing_facets: Vec<_> = facets.difference(&covered).cloned().collect();
        let facet_coverage = if facets.is_empty() {
            1.0
        } else {
            covered_facets.len() as f64 / facets.len() as f64
        };
        let redundancy = if evidence_passages == 0 {
            0.0
        } else {
            redundant_passages as f64 / evidence_passages as f64
        };
        let recall_at_k = if relevant_total == 0 {
            0.0
        } else {
            found as f64 / relevant_total as f64
        };
        let regression = baselines.get(id).map(|baseline| baseline - recall_at_k);
        queries.push(QueryMetrics {
            query_id: id.clone(),
            cluster: cluster.clone(),
            retrieved: retrieved.len(),
            relevant_total,
            recall_at_k,
            reciprocal_rank,
            facet_coverage,
            covered_facets,
            missing_facets,
            redundancy,
            redundant_passages,
            regression,
        });
    }
    let mut groups: BTreeMap<String, Vec<&QueryMetrics>> = BTreeMap::new();
    for q in &queries {
        groups
            .entry(if q.cluster.is_empty() {
                "(unclustered)".into()
            } else {
                q.cluster.clone()
            })
            .or_default()
            .push(q);
    }
    let mut clusters = Vec::new();
    for (cluster, members) in groups {
        let n = members.len() as f64;
        let mut missing = BTreeMap::new();
        for q in &members {
            for facet in &q.missing_facets {
                *missing.entry(facet.clone()).or_insert(0) += 1;
            }
        }
        let regression_values: Vec<_> = members.iter().filter_map(|q| q.regression).collect();
        clusters.push(ClusterMetrics {
            cluster,
            query_count: members.len(),
            mean_recall_at_k: members.iter().map(|q| q.recall_at_k).sum::<f64>() / n,
            mean_reciprocal_rank: members.iter().map(|q| q.reciprocal_rank).sum::<f64>() / n,
            mean_facet_coverage: members.iter().map(|q| q.facet_coverage).sum::<f64>() / n,
            mean_redundancy: members.iter().map(|q| q.redundancy).sum::<f64>() / n,
            mean_regression: (!regression_values.is_empty())
                .then(|| regression_values.iter().sum::<f64>() / regression_values.len() as f64),
            missing_facets: missing,
        });
    }
    let mut gap_ranking: Vec<_> = clusters.iter().map(|c| c.cluster.clone()).collect();
    gap_ranking.sort_by(|a, b| {
        let ca = clusters.iter().find(|c| &c.cluster == a).unwrap();
        let cb = clusters.iter().find(|c| &c.cluster == b).unwrap();
        (ca.mean_facet_coverage + ca.mean_recall_at_k)
            .total_cmp(&(cb.mean_facet_coverage + cb.mean_recall_at_k))
            .then_with(|| a.cmp(b))
    });
    let mut regression_ranking: Vec<_> = clusters
        .iter()
        .filter(|c| c.mean_regression.is_some())
        .map(|c| c.cluster.clone())
        .collect();
    regression_ranking.sort_by(|a, b| {
        let ca = clusters.iter().find(|c| &c.cluster == a).unwrap();
        let cb = clusters.iter().find(|c| &c.cluster == b).unwrap();
        cb.mean_regression
            .unwrap()
            .total_cmp(&ca.mean_regression.unwrap())
            .then_with(|| a.cmp(b))
    });
    Ok(Report {
        k,
        queries,
        clusters,
        gap_ranking,
        regression_ranking,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_hand_checkable_query_metrics_and_cluster_order() {
        let input = include_bytes!("../fixtures/evaluation.jsonl");
        let report = analyze(input.as_slice(), 3).unwrap();
        let q1 = report.queries.iter().find(|q| q.query_id == "q1").unwrap();
        assert_eq!(
            (
                q1.recall_at_k,
                q1.reciprocal_rank,
                q1.facet_coverage,
                q1.redundancy
            ),
            (1.0, 1.0, 1.0, 0.0)
        );
        assert_eq!(q1.covered_facets, vec!["alpha", "beta"]);
        let q2 = report.queries.iter().find(|q| q.query_id == "q2").unwrap();
        assert_eq!(
            (
                q2.recall_at_k,
                q2.reciprocal_rank,
                q2.facet_coverage,
                q2.redundancy
            ),
            (1.0, 0.5, 1.0, 0.5)
        );
        assert_eq!(report.gap_ranking, vec!["lookup"]);
        assert_eq!(report.regression_ranking, vec!["lookup"]);
    }

    #[test]
    fn rejects_duplicate_ids_and_bounds_oversized_jsonl_lines() {
        let duplicate = br#"{"type":"query","id":"q","text":"a"}
{"type":"query","id":"q","text":"b"}"#;
        assert!(analyze(duplicate.as_slice(), 1).is_err());
        let oversized = vec![b'x'; MAX_LINE_BYTES + 1];
        assert!(read_jsonl(oversized.as_slice()).is_err());
    }
}
