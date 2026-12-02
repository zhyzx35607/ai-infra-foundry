use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_SCENARIOS: usize = 10_000;
pub const MAX_SOURCES: usize = 256;
pub const MAX_RESULTS_PER_SOURCE: usize = 10_000;
pub const MAX_DOCUMENT_ID_BYTES: usize = 512;
pub const MAX_SOURCE_LABEL_BYTES: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResultEntry {
    pub document_id: String,
    pub rank: u32,
    #[serde(default)]
    pub score: Option<f64>,
}

/// A source's ranked retrieval output. Ranks may tie, and input order has no
/// influence on fusion or evidence ordering.

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResultList {
    pub source: String,
    pub results: Vec<ResultEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Strategy {
    ReciprocalRank { k: f64 },
    WeightedRank { weights: BTreeMap<String, f64> },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    pub strategy: Strategy,
    pub lists: Vec<ResultList>,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

fn default_limit() -> usize { 100 }

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Evidence {
    pub source: String,
    pub rank: u32,
    pub score: Option<f64>,
    pub contribution: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct FusedDocument {
    pub document_id: String,
    pub fused_score: f64,
    pub evidence: Vec<Evidence>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct FusionResult {
    pub id: String,
    pub strategy: Strategy,
    pub documents: Vec<FusedDocument>,
}

pub fn read_scenarios<R: BufRead>(reader: R, max_scenarios: usize) -> Result<Vec<Scenario>, String> {
    if max_scenarios > MAX_SCENARIOS { return Err(format!("scenario limit exceeds maximum {MAX_SCENARIOS}")); }
    let mut scenarios = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", index + 1))?;
        if line.len() > MAX_LINE_BYTES { return Err(format!("line {} exceeds {MAX_LINE_BYTES} bytes", index + 1)); }
        if line.trim().is_empty() { continue; }
        if scenarios.len() == max_scenarios { return Err(format!("input exceeds scenario limit {max_scenarios}")); }
        let scenario: Scenario = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", index + 1))?;
        validate(&scenario).map_err(|e| format!("line {}: {e}", index + 1))?;
        scenarios.push(scenario);
    }
    Ok(scenarios)
}

pub fn validate(s: &Scenario) -> Result<(), String> {
    if s.id.trim().is_empty() || s.id.len() > MAX_DOCUMENT_ID_BYTES { return Err("scenario id must be nonempty and bounded".into()); }
    if s.limit == 0 || s.limit > MAX_RESULTS_PER_SOURCE { return Err(format!("limit must be between 1 and {MAX_RESULTS_PER_SOURCE}")); }
    if s.lists.len() > MAX_SOURCES { return Err(format!("too many sources (maximum {MAX_SOURCES})")); }
    let mut labels = BTreeSet::new();
    for list in &s.lists {
        if list.source.trim().is_empty() || list.source.len() > MAX_SOURCE_LABEL_BYTES { return Err("source labels must be nonempty and bounded".into()); }
        if !labels.insert(&list.source) { return Err(format!("duplicate source label '{}'", list.source)); }
        if list.results.len() > MAX_RESULTS_PER_SOURCE { return Err(format!("source '{}' exceeds result limit", list.source)); }
        for item in &list.results {
            if item.document_id.trim().is_empty() || item.document_id.len() > MAX_DOCUMENT_ID_BYTES { return Err("document identities must be nonempty and bounded".into()); }
            if item.rank == 0 { return Err("ranks must be positive".into()); }
            if item.score.is_some_and(|score| !score.is_finite()) { return Err("scores must be finite".into()); }
        }
    }
    match &s.strategy {
        Strategy::ReciprocalRank { k } if !k.is_finite() || *k <= 0.0 || *k > 1_000_000.0 => Err("reciprocal-rank k must be finite and in (0, 1000000]".into()),
        Strategy::WeightedRank { weights } => {
            if weights.keys().any(|source| !labels.contains(source)) { return Err("weights may only name configured sources".into()); }
            if weights.values().any(|weight| !weight.is_finite() || *weight < 0.0 || *weight > 1_000_000.0) { return Err("weights must be finite and in [0, 1000000]".into()); }
            if labels.iter().any(|source| !weights.contains_key(*source)) { return Err("a weight is required for every source".into()); }
            if weights.values().all(|weight| *weight == 0.0) { return Err("at least one source weight must be positive".into()); }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn fuse(s: &Scenario) -> Result<FusionResult, String> {
    validate(s)?;
    // Normalize against the deepest rank actually present in each source.
    // Empty sources have no evidence, so their normalization value is unused.
    let maxima: BTreeMap<_, _> = s.lists.iter().map(|list| (list.source.as_str(), list.results.iter().map(|r| r.rank).max().unwrap_or(1))).collect();
    let mut documents: BTreeMap<String, Vec<Evidence>> = BTreeMap::new();
    for list in &s.lists {
        // Duplicate identity rows from one source represent one source vote.
        // Preserve the best (lowest) rank as its contribution, while retaining
        // every supplied row as evidence for auditability.
        let mut best_rank_by_document = BTreeMap::<&str, u32>::new();
        for item in &list.results {
            best_rank_by_document.entry(&item.document_id)
                .and_modify(|rank| *rank = (*rank).min(item.rank))
                .or_insert(item.rank);
        }
        for item in &list.results {
            let contribution = match &s.strategy {
                Strategy::ReciprocalRank { k } => 1.0 / (k + f64::from(best_rank_by_document[item.document_id.as_str()])),
                Strategy::WeightedRank { weights } => {
                    let max_rank = f64::from(maxima[list.source.as_str()]);
                    weights[&list.source] * (max_rank - f64::from(best_rank_by_document[item.document_id.as_str()]) + 1.0) / max_rank
                }
            };
            documents.entry(item.document_id.clone()).or_default().push(Evidence { source: list.source.clone(), rank: item.rank, score: item.score, contribution });
        }
    }
    let mut fused: Vec<_> = documents.into_iter().map(|(document_id, mut evidence)| {
        evidence.sort_by(|a, b| a.source.cmp(&b.source).then(a.rank.cmp(&b.rank)).then(a.score.unwrap_or(f64::NEG_INFINITY).total_cmp(&b.score.unwrap_or(f64::NEG_INFINITY))));
        // Repeated evidence from one source shares its single source vote.
        let fused_score = evidence.iter().fold(BTreeMap::<&str, f64>::new(), |mut contributions, item| {
            contributions.entry(&item.source)
                .and_modify(|value| *value = item.contribution)
                .or_insert(item.contribution);
            contributions
        }).values().sum();
        FusedDocument { document_id, fused_score, evidence }
    }).collect();
    fused.sort_by(|a, b| b.fused_score.total_cmp(&a.fused_score).then(a.document_id.cmp(&b.document_id)));
    fused.truncate(s.limit);
    Ok(FusionResult { id: s.id.clone(), strategy: s.strategy.clone(), documents: fused })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(source: &str, rows: &[(&str, u32)]) -> ResultList {
        ResultList { source: source.into(), results: rows.iter().map(|(document_id, rank)| ResultEntry { document_id: (*document_id).into(), rank: *rank, score: None }).collect() }
    }

    #[test]
    fn reciprocal_rank_deduplicates_and_aggregates_evidence_with_stable_ties() {
        let scenario = Scenario { id: "case".into(), strategy: Strategy::ReciprocalRank { k: 60.0 }, lists: vec![list("lexical", &[("shared", 1), ("lex-only", 2), ("shared", 3)]), list("vector", &[("shared", 1), ("vec-only", 2)])], limit: 10 };
        let result = fuse(&scenario).unwrap();
        assert_eq!(result.documents[0].document_id, "shared");
        assert_eq!(result.documents[0].evidence.len(), 3);
        assert_eq!(result.documents[1].document_id, "lex-only");
        assert_eq!(result.documents[2].document_id, "vec-only");
        let reversed = Scenario { lists: scenario.lists.iter().cloned().rev().collect(), ..scenario };
        assert_eq!(fuse(&reversed).unwrap(), result);
    }

    #[test]
    fn weighted_rank_normalizes_each_source_and_checks_parameters() {
        let scenario = Scenario { id: "weighted".into(), strategy: Strategy::WeightedRank { weights: [("a".into(), 2.0), ("b".into(), 2.5)].into() }, lists: vec![list("a", &[("first", 1), ("last", 3)]), list("b", &[("last", 1)])], limit: 10 };
        let result = fuse(&scenario).unwrap();
        assert_eq!(result.documents[0].document_id, "last");
        let invalid = Scenario { strategy: Strategy::ReciprocalRank { k: 0.0 }, ..scenario };
        assert!(fuse(&invalid).is_err());
    }

    #[test]
    fn duplicate_rows_keep_a_single_best_rank_vote_and_all_evidence() {
        let scenario = Scenario {
            id: "duplicates".into(),
            strategy: Strategy::ReciprocalRank { k: 1.0 },
            lists: vec![list("lexical", &[("same", 4), ("same", 1)])],
            limit: 10,
        };
        let result = fuse(&scenario).unwrap();
        assert_eq!(result.documents.len(), 1);
        assert_eq!(result.documents[0].evidence.len(), 2);
        assert_eq!(result.documents[0].fused_score, 0.5);
        assert!(result.documents[0].evidence.iter().all(|row| row.contribution == 0.5));
    }

    #[test]
    fn weighted_rank_is_deterministic_with_ties_missing_rows_and_reversed_sources() {
        let lists = vec![
            list("lexical", &[("shared", 1), ("lex-a", 2), ("lex-b", 2)]),
            list("vector", &[("shared", 1), ("vec-a", 3)]),
        ];
        let scenario = Scenario {
            id: "ordering".into(),
            strategy: Strategy::WeightedRank { weights: [("lexical".into(), 1.0), ("vector".into(), 1.0)].into() },
            lists: lists.clone(),
            limit: 10,
        };
        let mut reversed = scenario.clone();
        reversed.lists.reverse();
        let result = fuse(&scenario).unwrap();
        assert_eq!(fuse(&reversed).unwrap(), result);
        assert_eq!(result.documents[0].document_id, "shared");
        assert_eq!(result.documents[1].document_id, "lex-a");
        assert_eq!(result.documents[2].document_id, "lex-b");
        assert_eq!(result.documents[1].fused_score, result.documents[2].fused_score);
    }
}
