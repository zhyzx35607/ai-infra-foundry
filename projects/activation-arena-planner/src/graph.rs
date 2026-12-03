use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::error::Error;
use std::fmt::{Display, Formatter};

pub type TensorId = usize;
pub type OpId = usize;
pub type AliasGroupId = usize;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewAlias {
    pub group: AliasGroupId,
    pub offset: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TensorSpec {
    pub name: String,
    pub bytes: u64,
    pub alignment: u64,
    pub retained: bool,
    pub alias: Option<ViewAlias>,
}

impl TensorSpec {
    pub fn new(name: impl Into<String>, bytes: u64, alignment: u64) -> Self {
        Self {
            name: name.into(),
            bytes,
            alignment,
            retained: false,
            alias: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tensor {
    pub name: String,
    pub bytes: u64,
    pub alignment: u64,
    pub retained: bool,
    pub alias: Option<ViewAlias>,
    pub producer: Option<OpId>,
    pub consumers: Vec<OpId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Operation {
    pub name: String,
    pub inputs: Vec<TensorId>,
    pub outputs: Vec<TensorId>,
}

impl Operation {
    pub fn new(
        name: impl Into<String>,
        inputs: impl Into<Vec<TensorId>>,
        outputs: impl Into<Vec<TensorId>>,
    ) -> Self {
        Self {
            name: name.into(),
            inputs: inputs.into(),
            outputs: outputs.into(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Graph {
    pub tensors: Vec<Tensor>,
    pub operations: Vec<Operation>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lifetime {
    /// Index of the first operation that may observe the storage.
    pub start: usize,
    /// Index of the final operation that may observe the storage, inclusive.
    /// Retained values extend to `operations.len()`.
    pub end: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AliasGroup {
    /// Stable index in `Schedule::alias_groups`, used as the placement request ID.
    pub id: usize,
    /// The explicit IR alias group, or `None` for a single unaliased tensor.
    pub declared_id: Option<AliasGroupId>,
    pub size: u64,
    pub alignment: u64,
    pub members: Vec<TensorId>,
    pub lifetime: Lifetime,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Schedule {
    /// Operation IDs in deterministic execution order.
    pub order: Vec<OpId>,
    pub tensor_lifetimes: Vec<Lifetime>,
    /// Tensor ID to placement-group index.
    pub tensor_groups: Vec<usize>,
    pub alias_groups: Vec<AliasGroup>,
}

impl Schedule {
    /// Returns the maximum sum of simultaneously live alias-group footprints.
    pub fn peak_live_bytes(&self) -> Result<u64, GraphError> {
        let final_time = self
            .alias_groups
            .iter()
            .map(|group| group.lifetime.end)
            .max()
            .unwrap_or(0);
        let mut peak = 0;
        for time in 0..=final_time {
            let mut live = 0_u64;
            for group in &self.alias_groups {
                if group.lifetime.start <= time && time <= group.lifetime.end {
                    live = live
                        .checked_add(group.size)
                        .ok_or(GraphError::SizeOverflow)?;
                }
            }
            peak = peak.max(live);
        }
        Ok(peak)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GraphError {
    InvalidTensorId {
        op: OpId,
        tensor: TensorId,
    },
    DuplicateInput {
        op: OpId,
        tensor: TensorId,
    },
    DuplicateOutput {
        op: OpId,
        tensor: TensorId,
    },
    MultipleProducers {
        tensor: TensorId,
        first: OpId,
        second: OpId,
    },
    InvalidAlignment {
        tensor: TensorId,
        alignment: u64,
    },
    MisalignedAliasOffset {
        tensor: TensorId,
        offset: u64,
        alignment: u64,
    },
    InconsistentEdges {
        tensor: TensorId,
    },
    Cycle,
    SizeOverflow,
}

impl Display for GraphError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTensorId { op, tensor } => {
                write!(
                    formatter,
                    "operation {op} references missing tensor {tensor}"
                )
            }
            Self::DuplicateInput { op, tensor } => {
                write!(
                    formatter,
                    "operation {op} lists tensor {tensor} more than once"
                )
            }
            Self::DuplicateOutput { op, tensor } => {
                write!(
                    formatter,
                    "operation {op} produces tensor {tensor} more than once"
                )
            }
            Self::MultipleProducers {
                tensor,
                first,
                second,
            } => write!(
                formatter,
                "tensor {tensor} has producers {first} and {second}"
            ),
            Self::InvalidAlignment { tensor, alignment } => write!(
                formatter,
                "tensor {tensor} alignment {alignment} must be a nonzero power of two"
            ),
            Self::MisalignedAliasOffset {
                tensor,
                offset,
                alignment,
            } => write!(
                formatter,
                "tensor {tensor} alias offset {offset} is not aligned to {alignment}"
            ),
            Self::InconsistentEdges { tensor } => {
                write!(
                    formatter,
                    "tensor {tensor} producer/consumer edges are inconsistent"
                )
            }
            Self::Cycle => formatter.write_str("graph contains a dependency cycle"),
            Self::SizeOverflow => formatter.write_str("tensor byte-size arithmetic overflowed"),
        }
    }
}

impl Error for GraphError {}

impl Graph {
    /// Builds producer and consumer edges from the operation inputs and outputs.
    pub fn new(specs: Vec<TensorSpec>, operations: Vec<Operation>) -> Result<Self, GraphError> {
        let mut tensors: Vec<Tensor> = specs
            .into_iter()
            .map(|spec| Tensor {
                name: spec.name,
                bytes: spec.bytes,
                alignment: spec.alignment,
                retained: spec.retained,
                alias: spec.alias,
                producer: None,
                consumers: Vec::new(),
            })
            .collect();

        for (op_id, operation) in operations.iter().enumerate() {
            let mut seen_inputs = BTreeSet::new();
            for &tensor_id in &operation.inputs {
                let tensor = tensors
                    .get_mut(tensor_id)
                    .ok_or(GraphError::InvalidTensorId {
                        op: op_id,
                        tensor: tensor_id,
                    })?;
                if !seen_inputs.insert(tensor_id) {
                    return Err(GraphError::DuplicateInput {
                        op: op_id,
                        tensor: tensor_id,
                    });
                }
                tensor.consumers.push(op_id);
            }

            let mut seen_outputs = BTreeSet::new();
            for &tensor_id in &operation.outputs {
                let tensor = tensors
                    .get_mut(tensor_id)
                    .ok_or(GraphError::InvalidTensorId {
                        op: op_id,
                        tensor: tensor_id,
                    })?;
                if !seen_outputs.insert(tensor_id) {
                    return Err(GraphError::DuplicateOutput {
                        op: op_id,
                        tensor: tensor_id,
                    });
                }
                if let Some(first) = tensor.producer {
                    return Err(GraphError::MultipleProducers {
                        tensor: tensor_id,
                        first,
                        second: op_id,
                    });
                }
                tensor.producer = Some(op_id);
            }
        }

        let graph = Self {
            tensors,
            operations,
        };
        graph.validate()?;
        Ok(graph)
    }

    pub fn validate(&self) -> Result<(), GraphError> {
        let mut expected_producers = vec![None; self.tensors.len()];
        let mut expected_consumers = vec![Vec::new(); self.tensors.len()];

        for (op_id, operation) in self.operations.iter().enumerate() {
            let mut seen_inputs = BTreeSet::new();
            for &tensor_id in &operation.inputs {
                if tensor_id >= self.tensors.len() {
                    return Err(GraphError::InvalidTensorId {
                        op: op_id,
                        tensor: tensor_id,
                    });
                }
                if !seen_inputs.insert(tensor_id) {
                    return Err(GraphError::DuplicateInput {
                        op: op_id,
                        tensor: tensor_id,
                    });
                }
                expected_consumers[tensor_id].push(op_id);
            }

            let mut seen_outputs = BTreeSet::new();
            for &tensor_id in &operation.outputs {
                if tensor_id >= self.tensors.len() {
                    return Err(GraphError::InvalidTensorId {
                        op: op_id,
                        tensor: tensor_id,
                    });
                }
                if !seen_outputs.insert(tensor_id) {
                    return Err(GraphError::DuplicateOutput {
                        op: op_id,
                        tensor: tensor_id,
                    });
                }
                if let Some(first) = expected_producers[tensor_id] {
                    return Err(GraphError::MultipleProducers {
                        tensor: tensor_id,
                        first,
                        second: op_id,
                    });
                }
                expected_producers[tensor_id] = Some(op_id);
            }
        }

        for (tensor_id, tensor) in self.tensors.iter().enumerate() {
            if tensor.alignment == 0 || !tensor.alignment.is_power_of_two() {
                return Err(GraphError::InvalidAlignment {
                    tensor: tensor_id,
                    alignment: tensor.alignment,
                });
            }
            if let Some(alias) = tensor.alias {
                if alias.offset % tensor.alignment != 0 {
                    return Err(GraphError::MisalignedAliasOffset {
                        tensor: tensor_id,
                        offset: alias.offset,
                        alignment: tensor.alignment,
                    });
                }
                alias
                    .offset
                    .checked_add(tensor.bytes)
                    .ok_or(GraphError::SizeOverflow)?;
            }
            if tensor.producer != expected_producers[tensor_id]
                || tensor.consumers != expected_consumers[tensor_id]
            {
                return Err(GraphError::InconsistentEdges { tensor: tensor_id });
            }
        }

        self.topological_order().map(|_| ())
    }

    /// Schedules operations and computes tensor and alias-group lifetimes.
    pub fn schedule(&self) -> Result<Schedule, GraphError> {
        self.validate()?;
        let order = self.topological_order()?;
        let mut operation_times = vec![0; self.operations.len()];
        for (time, &op_id) in order.iter().enumerate() {
            operation_times[op_id] = time;
        }

        let mut tensor_lifetimes = Vec::with_capacity(self.tensors.len());
        for tensor in &self.tensors {
            let start = tensor.producer.map_or(0, |op_id| operation_times[op_id]);
            let mut end = tensor
                .consumers
                .iter()
                .map(|&op_id| operation_times[op_id])
                .max()
                .unwrap_or(start);
            if tensor.retained {
                end = end.max(self.operations.len());
            }
            tensor_lifetimes.push(Lifetime { start, end });
        }

        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
        enum GroupKey {
            Explicit(AliasGroupId),
            Tensor(TensorId),
        }

        let mut group_members = BTreeMap::<GroupKey, Vec<TensorId>>::new();
        for (tensor_id, tensor) in self.tensors.iter().enumerate() {
            let key = tensor.alias.map_or(GroupKey::Tensor(tensor_id), |alias| {
                GroupKey::Explicit(alias.group)
            });
            group_members.entry(key).or_default().push(tensor_id);
        }

        let mut tensor_groups = vec![0; self.tensors.len()];
        let mut alias_groups = Vec::with_capacity(group_members.len());
        for (group_id, (key, members)) in group_members.into_iter().enumerate() {
            let mut size = 0_u64;
            let mut alignment = 1_u64;
            let mut start = usize::MAX;
            let mut end = 0;
            for &tensor_id in &members {
                let tensor = &self.tensors[tensor_id];
                let offset = tensor.alias.map_or(0, |alias| alias.offset);
                let end_offset = offset
                    .checked_add(tensor.bytes)
                    .ok_or(GraphError::SizeOverflow)?;
                size = size.max(end_offset);
                alignment = alignment.max(tensor.alignment);
                let lifetime = tensor_lifetimes[tensor_id];
                start = start.min(lifetime.start);
                end = end.max(lifetime.end);
                tensor_groups[tensor_id] = group_id;
            }
            alias_groups.push(AliasGroup {
                id: group_id,
                declared_id: match key {
                    GroupKey::Explicit(alias_id) => Some(alias_id),
                    GroupKey::Tensor(_) => None,
                },
                size,
                alignment,
                members,
                lifetime: Lifetime { start, end },
            });
        }

        Ok(Schedule {
            order,
            tensor_lifetimes,
            tensor_groups,
            alias_groups,
        })
    }

    pub fn analyze(&self) -> Result<Schedule, GraphError> {
        self.schedule()
    }

    fn topological_order(&self) -> Result<Vec<OpId>, GraphError> {
        let mut indegree = vec![0_usize; self.operations.len()];
        let mut successors = vec![BTreeSet::new(); self.operations.len()];
        for (consumer_id, operation) in self.operations.iter().enumerate() {
            for &tensor_id in &operation.inputs {
                let producer_id = self
                    .tensors
                    .get(tensor_id)
                    .ok_or(GraphError::InvalidTensorId {
                        op: consumer_id,
                        tensor: tensor_id,
                    })?
                    .producer;
                if let Some(producer_id) = producer_id {
                    if producer_id >= self.operations.len() {
                        return Err(GraphError::InconsistentEdges { tensor: tensor_id });
                    }
                    if successors[producer_id].insert(consumer_id) {
                        indegree[consumer_id] += 1;
                    }
                }
            }
        }

        let mut ready = BinaryHeap::new();
        for (op_id, &degree) in indegree.iter().enumerate() {
            if degree == 0 {
                ready.push(Reverse(op_id));
            }
        }

        let mut order = Vec::with_capacity(self.operations.len());
        while let Some(Reverse(op_id)) = ready.pop() {
            order.push(op_id);
            for &successor in &successors[op_id] {
                indegree[successor] -= 1;
                if indegree[successor] == 0 {
                    ready.push(Reverse(successor));
                }
            }
        }
        if order.len() != self.operations.len() {
            return Err(GraphError::Cycle);
        }
        Ok(order)
    }
}

#[cfg(test)]
mod tests {
    use super::{AliasGroup, Graph, GraphError, Lifetime, Operation, TensorSpec, ViewAlias};

    fn spec(name: &str, bytes: u64) -> TensorSpec {
        TensorSpec::new(name, bytes, 8)
    }

    #[test]
    fn scheduling_is_deterministic_and_alias_lifetime_is_a_union() {
        let mut base = spec("base", 16);
        base.alias = Some(ViewAlias {
            group: 9,
            offset: 0,
        });
        let mut view = spec("view", 8);
        view.alias = Some(ViewAlias {
            group: 9,
            offset: 8,
        });
        let graph = Graph::new(
            vec![base, view, spec("out_a", 4), spec("out_b", 4)],
            vec![
                Operation::new("make_base", vec![], vec![0]),
                Operation::new("make_view", vec![], vec![1]),
                Operation::new("consume_base", vec![0], vec![2]),
                Operation::new("consume_view", vec![1], vec![3]),
            ],
        )
        .unwrap();

        let schedule = graph.schedule().unwrap();
        assert_eq!(schedule.order, vec![0, 1, 2, 3]);
        let aliased_group = schedule
            .alias_groups
            .iter()
            .find(|group| group.declared_id == Some(9))
            .unwrap();
        assert_eq!(aliased_group.size, 16);
        assert_eq!(aliased_group.members, vec![0, 1]);
        assert_eq!(aliased_group.lifetime, Lifetime { start: 0, end: 3 });
    }

    #[test]
    fn invalid_references_and_cycles_are_rejected() {
        let error = Graph::new(
            vec![spec("x", 8)],
            vec![Operation::new("bad", vec![1], vec![])],
        )
        .unwrap_err();
        assert!(matches!(error, GraphError::InvalidTensorId { .. }));

        let error = Graph::new(
            vec![spec("x", 8), spec("y", 8)],
            vec![
                Operation::new("x_from_y", vec![1], vec![0]),
                Operation::new("y_from_x", vec![0], vec![1]),
            ],
        )
        .unwrap_err();
        assert_eq!(error, GraphError::Cycle);
    }

    #[test]
    fn alias_extent_overflow_is_rejected() {
        let mut tensor = TensorSpec::new("overflow", 1, 1);
        tensor.alias = Some(ViewAlias {
            group: 1,
            offset: u64::MAX,
        });
        assert_eq!(
            Graph::new(vec![tensor], vec![]).unwrap_err(),
            GraphError::SizeOverflow
        );
    }

    #[test]
    fn lower_bound_checks_sum_overflow() {
        let groups = vec![
            AliasGroup {
                id: 0,
                declared_id: None,
                size: u64::MAX,
                alignment: 1,
                members: vec![],
                lifetime: Lifetime { start: 0, end: 0 },
            },
            AliasGroup {
                id: 1,
                declared_id: None,
                size: 1,
                alignment: 1,
                members: vec![],
                lifetime: Lifetime { start: 0, end: 0 },
            },
        ];
        let schedule = super::Schedule {
            order: vec![],
            tensor_lifetimes: vec![],
            tensor_groups: vec![],
            alias_groups: groups,
        };
        assert_eq!(schedule.peak_live_bytes(), Err(GraphError::SizeOverflow));
    }
}
