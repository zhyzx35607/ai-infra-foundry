use serde::Serialize;
use std::collections::BTreeMap;

/// Aggregated historical churn and current line ownership for one repository path.
/// `owners` maps author identities to the number of lines currently attributed to them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChurn {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    pub owners: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileMetrics {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    pub changed_lines: u64,
    /// Herfindahl concentration over blamed lines, in [0, 1]. Zero means no attributed lines.
    pub ownership_concentration: f64,
    /// Largest author's share of attributed lines, in [0, 1].
    pub dominant_owner_share: f64,
    /// Log-scaled churn component: ln(1 + additions + deletions).
    pub churn_score: f64,
    /// Transparent additive score: churn_score * (1 + ownership_concentration).
    pub impact_score: f64,
}

/// Compute deterministic churn and ownership metrics. BTreeMap inputs and outputs keep
/// serialization stable; empty ownership data produces zero concentration and share.
pub fn measure(file: &FileChurn) -> FileMetrics {
    let changed_lines = file.additions.saturating_add(file.deletions);
    let total_owned = file
        .owners
        .values()
        .copied()
        .fold(0u64, u64::saturating_add);
    let (ownership_concentration, dominant_owner_share) = if total_owned == 0 {
        (0.0, 0.0)
    } else {
        let total = total_owned as f64;
        let mut squares = 0.0;
        let mut dominant = 0u64;
        for count in file.owners.values().copied() {
            let share = count as f64 / total;
            squares += share * share;
            dominant = dominant.max(count);
        }
        (squares, dominant as f64 / total)
    };
    let churn_score = (changed_lines as f64).ln_1p();
    FileMetrics {
        path: file.path.clone(),
        additions: file.additions,
        deletions: file.deletions,
        changed_lines,
        ownership_concentration,
        dominant_owner_share,
        churn_score,
        impact_score: churn_score * (1.0 + ownership_concentration),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_churn_and_owner_concentration_components() {
        let metrics = measure(&FileChurn {
            path: "src/lib.rs".into(),
            additions: 3,
            deletions: 1,
            owners: BTreeMap::from([("alice".into(), 3), ("bob".into(), 1)]),
        });
        assert_eq!(metrics.changed_lines, 4);
        assert!((metrics.ownership_concentration - 0.625).abs() < 1e-12);
        assert!((metrics.dominant_owner_share - 0.75).abs() < 1e-12);
        assert!((metrics.impact_score - 4f64.ln_1p() * 1.625).abs() < 1e-12);
    }

    #[test]
    fn handles_missing_blame_and_saturates_line_count() {
        let metrics = measure(&FileChurn {
            path: "binary.dat".into(),
            additions: u64::MAX,
            deletions: 2,
            owners: BTreeMap::new(),
        });
        assert_eq!(metrics.changed_lines, u64::MAX);
        assert_eq!(metrics.ownership_concentration, 0.0);
        assert_eq!(metrics.dominant_owner_share, 0.0);
    }
}
