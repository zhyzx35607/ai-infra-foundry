use crate::parser::Sample;
use crate::Normalization;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct StackKey {
    pub frames: Vec<String>,
    pub time: Option<String>,
    pub thread: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DiffEntry {
    pub stack: StackKey,
    pub baseline_weight: f64,
    pub candidate_weight: f64,
    pub delta: f64,
    /// Relative change as a percentage. Undefined when the baseline is zero.
    pub percent_change: Option<f64>,
}

/// Compare folded samples by normalized stack and preserved time/thread dimensions.
/// Entries are ranked by descending positive delta, then by their stable stack key.
pub fn compare_profiles(
    baseline: &[Sample],
    candidate: &[Sample],
    normalization: Normalization,
) -> Vec<DiffEntry> {
    let mut weights = BTreeMap::<StackKey, (f64, f64)>::new();
    accumulate(baseline, 0, normalization, &mut weights);
    accumulate(candidate, 1, normalization, &mut weights);

    let mut entries: Vec<_> = weights
        .into_iter()
        .map(|(stack, (baseline_weight, candidate_weight))| {
            let delta = candidate_weight - baseline_weight;
            let percent_change =
                (baseline_weight != 0.0).then_some(delta / baseline_weight * 100.0);
            DiffEntry {
                stack,
                baseline_weight,
                candidate_weight,
                delta,
                percent_change,
            }
        })
        .collect();

    entries.sort_by(|left, right| {
        right
            .delta
            .total_cmp(&left.delta)
            .then_with(|| left.stack.cmp(&right.stack))
    });
    entries
}

fn accumulate(
    samples: &[Sample],
    profile: usize,
    normalization: Normalization,
    weights: &mut BTreeMap<StackKey, (f64, f64)>,
) {
    let mut ordered = samples
        .iter()
        .map(|sample| {
            (
                StackKey {
                    frames: sample
                        .frames
                        .iter()
                        .map(|frame| normalization.apply(frame))
                        .collect(),
                    time: sample.time.clone(),
                    thread: sample.thread.clone(),
                },
                sample.weight,
            )
        })
        .collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    for (key, weight) in ordered {
        let totals = weights.entry(key).or_default();
        if profile == 0 {
            totals.0 += weight;
        } else {
            totals.1 += weight;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::compare_profiles;
    use crate::parser::Sample;
    use crate::Normalization;

    fn sample(frames: &[&str], weight: f64, time: Option<&str>, thread: Option<&str>) -> Sample {
        Sample {
            frames: frames.iter().map(|frame| (*frame).to_owned()).collect(),
            weight,
            time: time.map(str::to_owned),
            thread: thread.map(str::to_owned),
        }
    }

    #[test]
    fn matching_preserves_dimensions_and_ranks_regressions_stably() {
        let baseline = vec![
            sample(&["root", "work"], 2.0, Some("t0"), Some("worker-a")),
            sample(&["root", "work"], 1.0, Some("t0"), Some("worker-a")),
            sample(&["root", "idle"], 4.0, Some("t0"), Some("worker-b")),
        ];
        let candidate = vec![
            sample(&["root", "work"], 8.0, Some("t0"), Some("worker-a")),
            sample(&["root", "idle"], 3.0, Some("t0"), Some("worker-b")),
            sample(&["root", "work"], 10.0, Some("t1"), Some("worker-a")),
        ];

        let diff = compare_profiles(&baseline, &candidate, Normalization::Exact);
        assert_eq!(diff.len(), 3);
        assert_eq!(diff[0].delta, 10.0);
        assert_eq!(diff[0].stack.time.as_deref(), Some("t1"));
        assert_eq!(diff[1].delta, 5.0);
        assert_eq!(diff[1].stack.thread.as_deref(), Some("worker-a"));
        assert_eq!(diff[1].baseline_weight, 3.0);
        assert_eq!(diff[1].candidate_weight, 8.0);
        assert!((diff[1].percent_change.unwrap() - 500.0 / 3.0).abs() < 1e-12);
        assert_eq!(diff[2].delta, -1.0);

        let mut reversed_baseline = baseline.clone();
        let mut reversed_candidate = candidate.clone();
        reversed_baseline.reverse();
        reversed_candidate.reverse();
        assert_eq!(
            compare_profiles(
                &reversed_baseline,
                &reversed_candidate,
                Normalization::Exact
            ),
            diff
        );
    }

    #[test]
    fn normalization_merges_equivalent_frames_and_zero_baseline_has_no_percent() {
        let baseline = vec![sample(&["run at 0xabc"], 1.0, None, None)];
        let candidate = vec![sample(&["run at 0xdef"], 2.0, None, None)];
        let diff = compare_profiles(&baseline, &candidate, Normalization::StripAddresses);

        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].stack.frames, vec!["run at <addr>"]);
        assert_eq!(diff[0].delta, 1.0);
        assert_eq!(diff[0].percent_change, Some(100.0));

        let added = compare_profiles(&[], &candidate, Normalization::Exact);
        assert_eq!(added[0].percent_change, None);
    }
}
