use crate::safetensors::{SafeTensors, TensorInfo};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// An index of tensor names across a set of validated safetensors shards.
///
/// Paths and tensor names are stored in lexical order so plans are stable even
/// when callers provide shard paths or requested names in a different order.
#[derive(Debug, Clone)]
pub struct ShardIndex {
    shards: Vec<ShardInfo>,
    tensors: BTreeMap<String, TensorLocation>,
}

#[derive(Debug, Clone)]
struct ShardInfo {
    path: PathBuf,
    file_size_bytes: u64,
}

#[derive(Debug, Clone)]
struct TensorLocation {
    shard_index: usize,
    info: TensorInfo,
}

/// A deterministic plan for loading a selected set of tensors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadPlan {
    /// Unique requested names in lexical order.
    pub requested: Vec<String>,
    /// Shards containing at least one requested tensor, in lexical path order.
    pub shards: Vec<PlannedShard>,
    /// Sum of selected tensor payload lengths. This is the exact byte range
    /// requested from the files, before filesystem page and header overhead.
    pub estimated_io_bytes: u64,
    /// Sum of full file sizes that would be memory-mapped for this plan.
    pub mapped_file_bytes: u64,
    /// Upper bound for simultaneously materializing all selected payloads.
    /// The mmap view API itself does not allocate this payload storage.
    pub peak_materialized_bytes: u64,
}

/// One shard's contribution to a load plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedShard {
    pub path: PathBuf,
    pub file_size_bytes: u64,
    /// Selected tensors in lexical name order.
    pub tensors: Vec<TensorInfo>,
    /// Sum of selected payload lengths from this shard.
    pub io_bytes: u64,
}

#[derive(Debug)]
pub enum PlanError {
    InvalidShard {
        path: PathBuf,
        message: String,
    },
    DuplicateTensor {
        name: String,
        first_path: PathBuf,
        duplicate_path: PathBuf,
    },
    MissingTensors {
        names: Vec<String>,
    },
    EstimateOverflow,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidShard { path, message } => {
                write!(f, "invalid shard {}: {message}", path.display())
            }
            Self::DuplicateTensor {
                name,
                first_path,
                duplicate_path,
            } => write!(
                f,
                "tensor {name:?} occurs in both {} and {}",
                first_path.display(),
                duplicate_path.display()
            ),
            Self::MissingTensors { names } => {
                write!(f, "requested tensors are missing: {}", names.join(", "))
            }
            Self::EstimateOverflow => f.write_str("load plan byte estimate overflowed u64"),
        }
    }
}

impl std::error::Error for PlanError {}

impl ShardIndex {
    /// Opens and validates each shard, then indexes its tensor metadata.
    pub fn from_paths<I, P>(paths: I) -> Result<Self, PlanError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut paths: Vec<PathBuf> = paths
            .into_iter()
            .map(|path| path.as_ref().to_path_buf())
            .collect();
        paths.sort();
        paths.dedup();

        let mut shards = Vec::with_capacity(paths.len());
        let mut tensors: BTreeMap<String, TensorLocation> = BTreeMap::new();

        for path in paths {
            let reader = SafeTensors::open(&path).map_err(|error| PlanError::InvalidShard {
                path: path.clone(),
                message: error.to_string(),
            })?;
            let file_size_bytes = reader.file_len();
            let shard_index = shards.len();
            shards.push(ShardInfo {
                path: path.clone(),
                file_size_bytes,
            });

            for name in reader.tensor_names() {
                let info = reader
                    .tensor_info(name)
                    .expect("tensor_names must return names present in tensor_info")
                    .clone();
                if let Some(previous) = tensors.get(name) {
                    return Err(PlanError::DuplicateTensor {
                        name: name.to_owned(),
                        first_path: shards[previous.shard_index].path.clone(),
                        duplicate_path: path.clone(),
                    });
                }
                tensors.insert(name.to_owned(), TensorLocation { shard_index, info });
            }
        }

        Ok(Self { shards, tensors })
    }

    /// Returns all indexed tensor names in lexical order.
    pub fn tensor_names(&self) -> impl Iterator<Item = &str> {
        self.tensors.keys().map(String::as_str)
    }

    /// Builds a deterministic plan for the requested tensor names.
    ///
    /// Repeated request names are collapsed into one selection. All missing
    /// names are reported together in lexical order.
    pub fn plan<I, S>(&self, requested: I) -> Result<LoadPlan, PlanError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let requested: BTreeSet<String> = requested
            .into_iter()
            .map(|name| name.as_ref().to_owned())
            .collect();
        let missing: Vec<String> = requested
            .iter()
            .filter(|name| !self.tensors.contains_key(name.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(PlanError::MissingTensors { names: missing });
        }

        let mut by_shard: BTreeMap<usize, Vec<TensorInfo>> = BTreeMap::new();
        let mut estimated_io_bytes = 0_u64;
        for name in &requested {
            let location = &self.tensors[name];
            let length =
                u64::try_from(location.info.data_offsets.end - location.info.data_offsets.start)
                    .map_err(|_| PlanError::EstimateOverflow)?;
            estimated_io_bytes = estimated_io_bytes
                .checked_add(length)
                .ok_or(PlanError::EstimateOverflow)?;
            by_shard
                .entry(location.shard_index)
                .or_default()
                .push(location.info.clone());
        }

        let mut shards = Vec::with_capacity(by_shard.len());
        let mut mapped_file_bytes = 0_u64;
        for (shard_index, tensors) in by_shard {
            let shard = &self.shards[shard_index];
            let io_bytes = tensors.iter().try_fold(0_u64, |total, tensor| {
                let length = u64::try_from(tensor.data_offsets.end - tensor.data_offsets.start)
                    .map_err(|_| PlanError::EstimateOverflow)?;
                total.checked_add(length).ok_or(PlanError::EstimateOverflow)
            })?;
            mapped_file_bytes = mapped_file_bytes
                .checked_add(shard.file_size_bytes)
                .ok_or(PlanError::EstimateOverflow)?;
            shards.push(PlannedShard {
                path: shard.path.clone(),
                file_size_bytes: shard.file_size_bytes,
                tensors,
                io_bytes,
            });
        }

        Ok(LoadPlan {
            requested: requested.into_iter().collect(),
            shards,
            estimated_io_bytes,
            mapped_file_bytes,
            peak_materialized_bytes: estimated_io_bytes,
        })
    }
}
