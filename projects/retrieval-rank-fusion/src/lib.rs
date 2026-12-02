use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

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
pub struct Contribution {
    pub source: String,
    pub rank: u32,
    pub score: Option<f64>,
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
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| format!("line {}: {error}", index + 1))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(format!("line {} exceeds {MAX_LINE_BYTES} bytes", index + 1));
        }
        if line.trim().is_empty() {
            continue;
        }
        if queries.len() == maximum {
            return Err(format!("input exceeds query limit {maximum}"));
        }
        let query: Query =
            serde_json::from_str(&line).map_err(|error| format!("line {}: {error}", index + 1))?;
        validate(&query).map_err(|error| format!("line {}: {error}", index + 1))?;
        queries.push(query);
    }
    Ok(queries)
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
    let mut rows: BTreeMap<String, Vec<Contribution>> = BTreeMap::new();
    for source in &query.sources {
        let best_ranks =
            source
                .candidates
                .iter()
                .fold(BTreeMap::<&str, u32>::new(), |mut ranks, row| {
                    ranks
                        .entry(row.id.as_str())
                        .and_modify(|rank| *rank = (*rank).min(row.rank))
                        .or_insert(row.rank);
                    ranks
                });
        let score_bounds = source.candidates.iter().filter_map(|row| row.score).fold(
            None,
            |bounds: Option<(f64, f64)>, score| {
                Some(bounds.map_or((score, score), |(min, max)| {
                    (min.min(score), max.max(score))
                }))
            },
        );
        for row in &source.candidates {
            let best_rank = best_ranks[row.id.as_str()];
            let (normalized_value, weight) = match &query.strategy {
                Strategy::ReciprocalRank { k } => (1.0 / (k + f64::from(best_rank)), 1.0),
                Strategy::NormalizedScore { weights } => {
                    let value = match (row.score, score_bounds) {
                        (Some(score), Some((min, max))) if max > min => (score - min) / (max - min),
                        (Some(_), Some(_)) => 1.0,
                        _ => 0.0,
                    };
                    (value, weights[&source.name])
                }
            };
            rows.entry(row.id.clone()).or_default().push(Contribution {
                source: source.name.clone(),
                rank: row.rank,
                score: row.score,
                normalized_value,
                weight,
                contribution: normalized_value * weight,
            });
        }
    }
    let mut candidates: Vec<_> = rows
        .into_iter()
        .map(|(candidate, mut contributions)| {
            contributions.sort_by(|a, b| {
                a.source.cmp(&b.source).then(a.rank.cmp(&b.rank)).then(
                    a.score
                        .unwrap_or(f64::NEG_INFINITY)
                        .total_cmp(&b.score.unwrap_or(f64::NEG_INFINITY)),
                )
            });
            let source_votes = contributions.iter().fold(
                BTreeMap::<&str, f64>::new(),
                |mut votes, contribution| {
                    votes
                        .entry(&contribution.source)
                        .and_modify(|vote| *vote = vote.max(contribution.contribution))
                        .or_insert(contribution.contribution);
                    votes
                },
            );
            let fused_score = source_votes.values().sum();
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
    let dcg: f64 = ranked
        .iter()
        .take(cutoff)
        .enumerate()
        .map(|(index, candidate)| {
            let grade = relevance
                .get(candidate.candidate.as_str())
                .copied()
                .unwrap_or(0);
            (2_f64.powf(f64::from(grade)) - 1.0) / ((index + 2) as f64).log2()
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
        .map(|(index, grade)| (2_f64.powf(f64::from(*grade)) - 1.0) / ((index + 2) as f64).log2())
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
        assert_eq!(result.candidates[0].contributions.len(), 3);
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
}
