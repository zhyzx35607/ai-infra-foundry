use crate::{Arc, FstData, State};
use std::collections::HashMap;
use std::fmt;

/// How equal adjacent keys are handled. Descending keys are always rejected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DuplicatePolicy {
    Reject,
    KeepFirst,
    Replace,
}

#[derive(Debug, Eq, PartialEq)]
pub enum BuildError {
    UnsortedKey,
    DuplicateKey,
    TooManyKeys,
    TooManyStates,
    InvalidFrontier,
    OutputOverflow,
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::UnsortedKey => "keys must be supplied in lexicographic byte order",
            Self::DuplicateKey => "duplicate key rejected by the configured policy",
            Self::TooManyKeys => "key count exceeds the supported range",
            Self::TooManyStates => "state count exceeds the supported range",
            Self::InvalidFrontier => "incremental builder frontier is inconsistent",
            Self::OutputOverflow => "output factoring arithmetic overflowed",
        };
        f.write_str(message)
    }
}

impl std::error::Error for BuildError {}

#[derive(Default)]
struct MutableState {
    final_output: Option<u64>,
    arcs: Vec<Arc>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Signature {
    final_output: Option<u64>,
    arcs: Vec<(u8, u64, u32)>,
}

/// Builds a minimal acyclic transducer from lexicographically ordered byte keys.
///
/// Completed suffix states are normalized by factoring their minimum output
/// toward the root, then interned by their normalized final output and arcs.
pub struct Builder {
    duplicate_policy: DuplicatePolicy,
    previous: Option<Vec<u8>>,
    frontier: Vec<MutableState>,
    registry: HashMap<Signature, u32>,
    states: Vec<State>,
    key_count: u64,
}

impl Builder {
    pub fn new(duplicate_policy: DuplicatePolicy) -> Self {
        Self {
            duplicate_policy,
            previous: None,
            frontier: vec![MutableState::default()],
            registry: HashMap::new(),
            states: Vec::new(),
            key_count: 0,
        }
    }

    /// Adds a key. Inputs must be nondecreasing; equal keys follow the selected policy.
    pub fn push(&mut self, key: &[u8], value: u64) -> Result<(), BuildError> {
        if let Some(previous) = self.previous.as_deref() {
            match key.cmp(previous) {
                std::cmp::Ordering::Less => return Err(BuildError::UnsortedKey),
                std::cmp::Ordering::Equal => match self.duplicate_policy {
                    DuplicatePolicy::Reject => return Err(BuildError::DuplicateKey),
                    DuplicatePolicy::KeepFirst => return Ok(()),
                    DuplicatePolicy::Replace => {
                        let leaf = self
                            .frontier
                            .last_mut()
                            .ok_or(BuildError::InvalidFrontier)?;
                        leaf.final_output = Some(value);
                        return Ok(());
                    }
                },
                std::cmp::Ordering::Greater => {}
            }
        }

        let previous_len = self.previous.as_ref().map_or(0, Vec::len);
        let common = self.previous.as_deref().map_or(0, |previous| {
            previous
                .iter()
                .zip(key)
                .take_while(|(left, right)| left == right)
                .count()
        });

        if self.previous.is_some() {
            self.minimize_suffix(common)?;
        }

        if self.frontier.len() != common + 1 {
            return Err(BuildError::InvalidFrontier);
        }
        for _ in common..key.len() {
            self.frontier.push(MutableState::default());
        }
        let leaf = self
            .frontier
            .last_mut()
            .ok_or(BuildError::InvalidFrontier)?;
        leaf.final_output = Some(value);

        self.key_count = self
            .key_count
            .checked_add(1)
            .ok_or(BuildError::TooManyKeys)?;
        self.previous = Some(key.to_vec());

        // The old key can be a prefix of the new one; its frontier state remains live.
        debug_assert!(common <= previous_len);
        Ok(())
    }

    /// Finalizes the transducer. The returned state IDs are in child-before-parent order.
    pub fn finish(mut self) -> Result<FstData, BuildError> {
        self.minimize_suffix(0)?;
        if self.frontier.len() != 1 {
            return Err(BuildError::InvalidFrontier);
        }
        let root = self.frontier.pop().ok_or(BuildError::InvalidFrontier)?;
        let (root, root_output) = self.intern(root)?;
        Ok(FstData {
            states: self.states,
            root,
            root_output,
            key_count: self.key_count,
        })
    }

    fn minimize_suffix(&mut self, common: usize) -> Result<(), BuildError> {
        let previous_len = self.previous.as_ref().map_or(0, Vec::len);
        if self.frontier.len() != previous_len + 1 || common > previous_len {
            return Err(BuildError::InvalidFrontier);
        }

        while self.frontier.len() > common + 1 {
            let depth = self.frontier.len() - 1;
            let label = self
                .previous
                .as_ref()
                .and_then(|previous| previous.get(depth - 1))
                .copied()
                .ok_or(BuildError::InvalidFrontier)?;
            let child = self.frontier.pop().ok_or(BuildError::InvalidFrontier)?;
            let (target, output) = self.intern(child)?;
            let parent = self
                .frontier
                .last_mut()
                .ok_or(BuildError::InvalidFrontier)?;
            parent.arcs.push(Arc {
                label,
                output,
                target,
            });
        }
        Ok(())
    }

    fn intern(&mut self, state: MutableState) -> Result<(u32, u64), BuildError> {
        if state
            .arcs
            .windows(2)
            .any(|pair| pair[0].label >= pair[1].label)
        {
            return Err(BuildError::InvalidFrontier);
        }

        let common_output = state
            .final_output
            .into_iter()
            .chain(state.arcs.iter().map(|arc| arc.output))
            .min()
            .unwrap_or(0);
        let final_output = state
            .final_output
            .map(|output| {
                output
                    .checked_sub(common_output)
                    .ok_or(BuildError::OutputOverflow)
            })
            .transpose()?;
        let arcs = state
            .arcs
            .iter()
            .map(|arc| {
                Ok((
                    arc.label,
                    arc.output
                        .checked_sub(common_output)
                        .ok_or(BuildError::OutputOverflow)?,
                    arc.target,
                ))
            })
            .collect::<Result<Vec<_>, BuildError>>()?;
        let signature = Signature { final_output, arcs };
        if let Some(&id) = self.registry.get(&signature) {
            return Ok((id, common_output));
        }

        let id = u32::try_from(self.states.len()).map_err(|_| BuildError::TooManyStates)?;
        let arcs = signature
            .arcs
            .iter()
            .map(|&(label, output, target)| Arc {
                label,
                output,
                target,
            })
            .collect();
        self.states.push(State {
            final_output: signature.final_output,
            arcs,
        });
        self.registry.insert(signature, id);
        Ok((id, common_output))
    }
}
