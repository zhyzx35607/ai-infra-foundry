mod builder;
mod format;

pub use builder::{BuildError, Builder, DuplicatePolicy};
pub use format::{write_artifact, Entries, Error as FormatError, MappedFst, Stats};

#[derive(Clone, Debug)]
pub(crate) struct Arc {
    pub(crate) label: u8,
    pub(crate) output: u64,
    pub(crate) target: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct State {
    pub(crate) final_output: Option<u64>,
    pub(crate) arcs: Vec<Arc>,
}

#[derive(Clone, Debug)]
pub struct FstData {
    pub(crate) states: Vec<State>,
    pub(crate) root: u32,
    pub(crate) root_output: u64,
    pub(crate) key_count: u64,
}

impl FstData {
    pub fn state_count(&self) -> usize {
        self.states.len()
    }

    pub fn key_count(&self) -> u64 {
        self.key_count
    }
}
