use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead};

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_QUERIES: usize = 10_000;
pub const MAX_SOURCES: usize = 256;
pub const MAX_CANDIDATES_PER_SOURCE: usize = 10_000;
pub const MAX_ID_BYTES: usize = 512;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: String,
    pub rank: u32,
    #[serde(default)]
    pub score: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub name: String,
    pub candidates: Vec<Candidate>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Strategy {
    ReciprocalRank { k: f64 },
    NormalizedScore { weights: BTreeMap<String, f64> },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Judgment {
    pub candidate: String,
    pub relevance: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub id: String,
    pub strategy: Strategy,
    pub sources: Vec<Source>,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub judgments: Vec<Judgment>,
}

fn default_limit() -> usize {
    100
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SourceEvidence {
    pub rank: u32,
    pub score: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Contribution {
    pub source: String,
    pub evidence: Vec<SourceEvidence>,
    pub normalized_value: f64,
    pub weight: f64,
    pub contribution: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RankedCandidate {
    pub candidate: String,
    pub fused_score: f64,
    pub contributions: Vec<Contribution>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub recall_at_k: f64,
    pub mrr: f64,
    pub ndcg_at_k: f64,
    pub relevant_count: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct QueryResult {
    pub id: String,
    pub strategy: Strategy,
    pub candidates: Vec<RankedCandidate>,
    pub metrics: Option<Metrics>,
}

pub fn read_queries<R: BufRead>(reader: R, maximum: usize) -> Result<Vec<Query>, String> {
    if maximum > MAX_QUERIES {
        return Err(format!("query limit exceeds maximum {MAX_QUERIES}"));
    }
    let mut queries = Vec::new();
    let mut reader = reader;
    let mut line_number = 0;
    while let Some(bytes) = read_bounded_line(&mut reader)
        .map_err(|error| format!("line {}: {error}", line_number + 1))?
    {
        line_number += 1;
        let line = String::from_utf8(bytes)
            .map_err(|error| format!("line {line_number}: input is not UTF-8: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        if queries.len() == maximum {
            return Err(format!("input exceeds query limit {maximum}"));
        }
        let query: Query =
            serde_json::from_str(&line).map_err(|error| format!("line {line_number}: {error}"))?;
        validate(&query).map_err(|error| format!("line {line_number}: {error}"))?;
        queries.push(query);
    }
    Ok(queries)
}

// Read at most MAX_LINE_BYTES + 1 bytes of content, then drain the remainder
// of an oversized record without allocating it. The newline is not part of the
// content limit, matching the JSONL record boundary.
fn read_bounded_line<R: BufRead>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            if line.is_empty() && !oversized {
                return Ok(None);
            }
            break;
        }
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let content_len = newline.unwrap_or(buffer.len());
        let record_len = if newline.is_some() && content_len > 0 && buffer[content_len - 1] == b'\r'
        {
            content_len - 1
        } else {
            content_len
        };
        if !oversized {
            let remaining = MAX_LINE_BYTES.saturating_add(1).saturating_sub(line.len());
            let copy_len = record_len.min(remaining);
            line.extend_from_slice(&buffer[..copy_len]);
            oversized = line.len() > MAX_LINE_BYTES;
        }
        let consumed = content_len + usize::from(newline.is_some());
        reader.consume(consumed);
        if newline.is_some() {
            break;
        }
    }
    if oversized {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("record exceeds {MAX_LINE_BYTES} bytes"),
        ))
    } else {
        Ok(Some(line))
    }
}

pub fn validate(query: &Query) -> Result<(), String> {
    if query.id.trim().is_empty() || query.id.len() > MAX_ID_BYTES {
        return Err("query id must be nonempty and bounded".into());
    }
    if query.limit == 0 || query.limit > MAX_CANDIDATES_PER_SOURCE {
        return Err(format!(
            "limit must be between 1 and {MAX_CANDIDATES_PER_SOURCE}"
        ));
    }
    if query.sources.len() > MAX_SOURCES {
        return Err(format!("too many sources (maximum {MAX_SOURCES})"));
    }
    let mut names = BTreeSet::new();
    for source in &query.sources {
        if source.name.trim().is_empty() || source.name.len() > 128 {
            return Err("source names must be nonempty and bounded".into());
        }
        if !names.insert(source.name.as_str()) {
            return Err(format!("duplicate source '{}'", source.name));
        }
        if source.candidates.len() > MAX_CANDIDATES_PER_SOURCE {
            return Err(format!("source '{}' exceeds candidate limit", source.name));
        }
        for candidate in &source.candidates {
            if candidate.id.trim().is_empty() || candidate.id.len() > MAX_ID_BYTES {
                return Err("candidate ids must be nonempty and bounded".into());
            }
            if candidate.rank == 0 {
                return Err("ranks must be positive".into());
            }
            if candidate.score.is_some_and(|score| !score.is_finite()) {
                return Err("scores must be finite".into());
            }
        }
    }
    match &query.strategy {
        Strategy::ReciprocalRank { k } if !k.is_finite() || *k <= 0.0 || *k > 1_000_000.0 => Err(
            String::from("reciprocal-rank k must be finite and in (0, 1000000]"),
        ),
        Strategy::NormalizedScore { weights } => {
            if weights.keys().any(|name| !names.contains(name.as_str())) {
                return Err("weights may only name configured sources".into());
            }
            if weights
                .values()
                .any(|weight| !weight.is_finite() || *weight < 0.0 || *weight > 1_000_000.0)
            {
                return Err("weights must be finite and in [0, 1000000]".into());
            }
            if names.iter().any(|name| !weights.contains_key(*name)) {
                return Err("a weight is required for every source".into());
            }
            if weights.values().all(|weight| *weight == 0.0) {
                return Err("at least one source weight must be positive".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }?;
    let mut judgment_ids = BTreeSet::new();
    for judgment in &query.judgments {
        if judgment.candidate.trim().is_empty() || judgment.candidate.len() > MAX_ID_BYTES {
            return Err("judgment candidate ids must be nonempty and bounded".into());
        }
        if !judgment_ids.insert(judgment.candidate.as_str()) {
            return Err(format!("duplicate judgment for '{}'", judgment.candidate));
        }
    }
    Ok(())
}

pub fn fuse(query: &Query) -> Result<QueryResult, String> {
    validate(query)?;
    let mut rows: BTreeMap<String, BTreeMap<String, Vec<SourceEvidence>>> = BTreeMap::new();
    let mut score_bounds = BTreeMap::new();
    for source in &query.sources {
        let bounds = source.candidates.iter().filter_map(|row| row.score).fold(
            None,
            |bounds: Option<(f64, f64)>, score| {
                Some(bounds.map_or((score, score), |(min, max)| {
                    (min.min(score), max.max(score))
                }))
            },
        );
        score_bounds.insert(source.name.as_str(), bounds);
        for row in &source.candidates {
            rows.entry(row.id.clone())
                .or_default()
                .entry(source.name.clone())
                .or_default()
                .push(SourceEvidence {
                    rank: row.rank,
                    score: row.score,
                });
        }
    }
    let mut candidates: Vec<_> = rows
        .into_iter()
        .map(|(candidate, source_evidence)| {
            let contributions: Vec<_> = source_evidence
                .into_iter()
                .map(|(source, mut evidence)| {
                    evidence.sort_by(|a, b| {
                        a.rank.cmp(&b.rank).then_with(|| match (a.score, b.score) {
                            (Some(left), Some(right)) => left.total_cmp(&right),
                            (None, Some(_)) => std::cmp::Ordering::Less,
                            (Some(_), None) => std::cmp::Ordering::Greater,
                            (None, None) => std::cmp::Ordering::Equal,
                        })
                    });
                    let normalized_value = match &query.strategy {
                        Strategy::ReciprocalRank { k } => {
                            let best_rank = evidence.iter().map(|row| row.rank).min().unwrap_or(1);
                            1.0 / (k + f64::from(best_rank))
                        }
                        Strategy::NormalizedScore { .. } => {
                            let source_bounds = score_bounds[source.as_str()];
                            evidence
                                .iter()
                                .map(|row| match (row.score, source_bounds) {
                                    (Some(score), Some((min, max))) if max > min => {
                                        normalize_score(score, min, max)
                                    }
                                    (Some(_), Some(_)) => 1.0,
                                    _ => 0.0,
                                })
                                .fold(0.0, f64::max)
                        }
                    };
                    let weight = match &query.strategy {
                        Strategy::ReciprocalRank { .. } => 1.0,
                        Strategy::NormalizedScore { weights } => weights[&source],
                    };
                    Contribution {
                        source,
                        evidence,
                        normalized_value,
                        weight,
                        contribution: normalized_value * weight,
                    }
                })
                .collect();
            let fused_score = contributions.iter().map(|item| item.contribution).sum();
            RankedCandidate {
                candidate,
                fused_score,
                contributions,
            }
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.fused_score
            .total_cmp(&a.fused_score)
            .then(a.candidate.cmp(&b.candidate))
    });
    candidates.truncate(query.limit);
    let metrics = if query.judgments.is_empty() {
        None
    } else {
        Some(evaluate(&candidates, &query.judgments, query.limit))
    };
    Ok(QueryResult {
        id: query.id.clone(),
        strategy: query.strategy.clone(),
        candidates,
        metrics,
    })
}

fn normalize_score(score: f64, min: f64, max: f64) -> f64 {
    if min < 0.0 && max > 0.0 {
        // Scaling first avoids overflow in max - min for opposite-sign extremes.
        let scale = min.abs().max(max.abs());
        ((score / scale - min / scale) / (max / scale - min / scale)).clamp(0.0, 1.0)
    } else {
        ((score - min) / (max - min)).clamp(0.0, 1.0)
    }
}

pub fn evaluate(ranked: &[RankedCandidate], judgments: &[Judgment], k: usize) -> Metrics {
    let relevance: BTreeMap<_, _> = judgments
        .iter()
        .map(|judgment| (judgment.candidate.as_str(), judgment.relevance))
        .collect();
    let relevant_count = judgments
        .iter()
        .filter(|judgment| judgment.relevance > 0)
        .count();
    let cutoff = k.min(ranked.len());
    let hits = ranked
        .iter()
        .take(cutoff)
        .filter(|candidate| {
            relevance
                .get(candidate.candidate.as_str())
                .is_some_and(|grade| *grade > 0)
        })
        .count();
    let reciprocal_rank = ranked
        .iter()
        .position(|candidate| {
            relevance
                .get(candidate.candidate.as_str())
                .is_some_and(|grade| *grade > 0)
        })
        .map_or(0.0, |index| 1.0 / (index + 1) as f64);
    let max_relevance = judgments
        .iter()
        .map(|judgment| judgment.relevance)
        .max()
        .unwrap_or(0);
    let minimum_gain = 2.0_f64.powf(-f64::from(max_relevance));
    let scaled_gain =
        |grade: u32| 2.0_f64.powf(f64::from(grade) - f64::from(max_relevance)) - minimum_gain;
    let dcg: f64 = ranked
        .iter()
        .take(cutoff)
        .enumerate()
        .map(|(index, candidate)| {
            let grade = relevance
                .get(candidate.candidate.as_str())
                .copied()
                .unwrap_or(0);
            scaled_gain(grade) / ((index + 2) as f64).log2()
        })
        .sum();
    let mut ideal: Vec<_> = judgments
        .iter()
        .map(|judgment| judgment.relevance)
        .collect();
    ideal.sort_unstable_by(|a, b| b.cmp(a));
    let idcg: f64 = ideal
        .iter()
        .take(k)
        .enumerate()
        .map(|(index, grade)| scaled_gain(*grade) / ((index + 2) as f64).log2())
        .sum();
    Metrics {
        recall_at_k: if relevant_count == 0 {
            0.0
        } else {
            hits as f64 / relevant_count as f64
        },
        mrr: reciprocal_rank,
        ndcg_at_k: if idcg == 0.0 { 0.0 } else { dcg / idcg },
        relevant_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn query() -> Query {
        Query {
            id: "q".into(),
            strategy: Strategy::ReciprocalRank { k: 1.0 },
            sources: vec![
                Source {
                    name: "lexical".into(),
                    candidates: vec![
                        Candidate {
                            id: "b".into(),
                            rank: 1,
                            score: None,
                        },
                        Candidate {
                            id: "a".into(),
                            rank: 2,
                            score: None,
                        },
                        Candidate {
                            id: "b".into(),
                            rank: 4,
                            score: None,
                        },
                    ],
                },
                Source {
                    name: "vector".into(),
                    candidates: vec![
                        Candidate {
                            id: "b".into(),
                            rank: 1,
                            score: None,
                        },
                        Candidate {
                            id: "c".into(),
                            rank: 2,
                            score: None,
                        },
                    ],
                },
            ],
            limit: 10,
            judgments: vec![
                Judgment {
                    candidate: "a".into(),
                    relevance: 1,
                },
                Judgment {
                    candidate: "b".into(),
                    relevance: 1,
                },
            ],
        }
    }

    #[test]
    fn merges_duplicates_and_breaks_equal_scores_lexically() {
        let result = fuse(&query()).unwrap();
        assert_eq!(result.candidates[0].candidate, "b");
        assert_eq!(result.candidates[0].contributions.len(), 2);
        assert_eq!(result.candidates[0].contributions[0].evidence.len(), 2);
        assert_eq!(result.candidates[0].fused_score, 1.0);
        assert_eq!(result.candidates[1].candidate, "a");
        assert_eq!(result.candidates[2].candidate, "c");
        assert_eq!(result.metrics.as_ref().unwrap().mrr, 1.0);
    }

    #[test]
    fn normalized_scores_and_metrics_are_calibrated() {
        let mut input = query();
        input.strategy = Strategy::NormalizedScore {
            weights: [("lexical".into(), 1.0), ("vector".into(), 2.0)].into(),
        };
        input.sources[0].candidates = vec![
            Candidate {
                id: "a".into(),
                rank: 1,
                score: Some(10.0),
            },
            Candidate {
                id: "b".into(),
                rank: 2,
                score: Some(0.0),
            },
        ];
        input.sources[1].candidates = vec![
            Candidate {
                id: "b".into(),
                rank: 1,
                score: Some(3.0),
            },
            Candidate {
                id: "c".into(),
                rank: 2,
                score: Some(1.0),
            },
        ];
        let result = fuse(&input).unwrap();
        assert_eq!(result.candidates[0].candidate, "b");
        assert!((result.candidates[0].fused_score - 2.0).abs() < 1e-12);
        assert!((result.metrics.as_ref().unwrap().mrr - 1.0).abs() < 1e-12);
    }

    #[test]
    fn score_normalization_handles_extreme_ranges_and_ndcg_handles_large_grades() {
        let mut input = query();
        input.strategy = Strategy::NormalizedScore {
            weights: [("lexical".into(), 1.0)].into(),
        };
        input.sources = vec![Source {
            name: "lexical".into(),
            candidates: vec![
                Candidate {
                    id: "max".into(),
                    rank: 1,
                    score: Some(f64::MAX),
                },
                Candidate {
                    id: "mid".into(),
                    rank: 2,
                    score: Some(0.0),
                },
                Candidate {
                    id: "min".into(),
                    rank: 3,
                    score: Some(-f64::MAX),
                },
            ],
        }];
        input.judgments = vec![Judgment {
            candidate: "max".into(),
            relevance: u32::MAX,
        }];

        let result = fuse(&input).unwrap();
        assert_eq!(result.candidates[0].candidate, "max");
        assert_eq!(result.candidates[0].fused_score, 1.0);
        assert_eq!(result.candidates[1].candidate, "mid");
        assert_eq!(result.candidates[1].fused_score, 0.5);
        assert!(result.metrics.as_ref().unwrap().ndcg_at_k.is_finite());
        assert_eq!(result.metrics.as_ref().unwrap().ndcg_at_k, 1.0);
    }

    #[test]
    fn rejects_oversized_jsonl_records() {
        let line = vec![b' '; MAX_LINE_BYTES + 1];
        let error = read_queries(Cursor::new(line), 1).unwrap_err();
        assert!(error.contains("record exceeds"));
    }
}
