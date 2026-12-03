use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const MAX_OPERATORS: usize = 256;
pub const MAX_VALUES: usize = 16_384;
pub const MAX_RANK: usize = 16;
pub const MAX_INPUTS_PER_OPERATOR: usize = 64;
pub const MAX_TENSOR_ELEMENTS: u64 = 1_000_000_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub version: u32,
    pub values: Vec<TensorValue>,
    pub operators: Vec<Operator>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TensorValue {
    pub id: String,
    pub shape: TensorShape,
    pub element_bytes: u8,
    pub layout: TensorLayout,
    #[serde(default)]
    pub alias_set: Option<String>,
    #[serde(default)]
    pub observable: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TensorShape {
    pub dimensions: Vec<u64>,
}

impl TensorShape {
    pub fn element_count(&self) -> Option<u64> {
        self.dimensions
            .iter()
            .try_fold(1u64, |product, dimension| product.checked_mul(*dimension))
    }

    pub fn byte_count(&self, element_bytes: u8) -> Option<u64> {
        self.element_count()?.checked_mul(u64::from(element_bytes))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TensorLayout {
    pub kind: LayoutKind,
    pub strides: Vec<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Contiguous,
    Strided,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Operator {
    pub id: String,
    pub kind: OperatorKind,
    pub inputs: Vec<ValueUse>,
    pub output: String,
    #[serde(default)]
    pub side_effect: SideEffect,
    #[serde(default)]
    pub barrier: SyncScope,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum OperatorKind {
    Pointwise,
    Reduction { axes: Vec<usize>, keep_dims: bool },
    Copy,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ValueUse {
    pub value: String,
    #[serde(default)]
    pub expected_layout: Option<TensorLayout>,
    #[serde(default)]
    pub access: AccessMode,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    #[default]
    Read,
    Write,
    ReadWrite,
}

impl AccessMode {
    pub fn writes(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SideEffect {
    #[default]
    Pure,
    ReadsState,
    WritesState,
    Atomic,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncScope {
    #[default]
    None,
    Warp,
    Block,
    Grid,
    Device,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramIndex<'a> {
    pub values: HashMap<&'a str, &'a TensorValue>,
    pub operators: HashMap<&'a str, &'a Operator>,
    pub producer_by_value: HashMap<&'a str, &'a Operator>,
    pub operator_positions: HashMap<&'a str, usize>,
    pub consumers_by_value: HashMap<&'a str, Vec<&'a Operator>>,
}

impl Program {
    pub fn index(&self) -> Result<ProgramIndex<'_>, String> {
        if self.version != 1 {
            return Err(format!("version must be 1, got {}", self.version));
        }
        if self.values.len() > MAX_VALUES || self.operators.len() > MAX_OPERATORS {
            return Err(format!(
                "program exceeds bounds of {MAX_VALUES} values or {MAX_OPERATORS} operators"
            ));
        }

        let mut values = HashMap::with_capacity(self.values.len());
        for value in &self.values {
            if value.id.is_empty() || values.insert(value.id.as_str(), value).is_some() {
                return Err(format!(
                    "tensor value ID is empty or duplicated: {:?}",
                    value.id
                ));
            }
            validate_value(value)?;
        }

        let mut operators = HashMap::with_capacity(self.operators.len());
        let mut producer_by_value = HashMap::with_capacity(self.operators.len());
        let mut operator_positions = HashMap::with_capacity(self.operators.len());
        let mut consumers_by_value: HashMap<&str, Vec<&Operator>> = HashMap::new();
        for (position, operator) in self.operators.iter().enumerate() {
            if operator.id.is_empty() || operators.insert(operator.id.as_str(), operator).is_some()
            {
                return Err(format!(
                    "operator ID is empty or duplicated: {:?}",
                    operator.id
                ));
            }
            operator_positions.insert(operator.id.as_str(), position);
            if operator.inputs.len() > MAX_INPUTS_PER_OPERATOR {
                return Err(format!(
                    "operator {} exceeds the {MAX_INPUTS_PER_OPERATOR}-input bound",
                    operator.id
                ));
            }
            let output = values.get(operator.output.as_str()).ok_or_else(|| {
                format!(
                    "operator {} has unknown output {}",
                    operator.id, operator.output
                )
            })?;
            if producer_by_value
                .insert(output.id.as_str(), operator)
                .is_some()
            {
                return Err(format!("tensor value {} has multiple producers", output.id));
            }
            let mut seen_inputs = HashSet::new();
            for input in &operator.inputs {
                if !values.contains_key(input.value.as_str()) {
                    return Err(format!(
                        "operator {} has unknown input {}",
                        operator.id, input.value
                    ));
                }
                if seen_inputs.insert(input.value.as_str()) {
                    consumers_by_value
                        .entry(input.value.as_str())
                        .or_default()
                        .push(operator);
                }
            }
        }

        for operator in &self.operators {
            for input in &operator.inputs {
                if let Some(producer) = producer_by_value.get(input.value.as_str()) {
                    if operator_positions[producer.id.as_str()]
                        >= operator_positions[operator.id.as_str()]
                    {
                        return Err(format!(
                            "operator {} consumes {} before its producer {}",
                            operator.id, input.value, producer.id
                        ));
                    }
                }
            }
        }

        Ok(ProgramIndex {
            values,
            operators,
            producer_by_value,
            operator_positions,
            consumers_by_value,
        })
    }
}

fn validate_value(value: &TensorValue) -> Result<(), String> {
    if value.element_bytes == 0 {
        return Err(format!("value {} has zero element size", value.id));
    }
    if value.shape.dimensions.len() > MAX_RANK || value.shape.dimensions.contains(&0) {
        return Err(format!("value {} has invalid bounded shape", value.id));
    }
    let elements = value
        .shape
        .element_count()
        .filter(|count| *count <= MAX_TENSOR_ELEMENTS)
        .ok_or_else(|| format!("value {} exceeds the supported element bound", value.id))?;
    if elements
        .checked_mul(u64::from(value.element_bytes))
        .is_none()
    {
        return Err(format!("value {} byte size overflows", value.id));
    }
    if let Some(alias_set) = &value.alias_set {
        if alias_set.is_empty() {
            return Err(format!("value {} has an empty alias set", value.id));
        }
    }
    if value.layout.strides.len() != value.shape.dimensions.len() {
        return Err(format!(
            "value {} layout rank does not match shape rank",
            value.id
        ));
    }
    if value.layout.strides.contains(&0) {
        return Err(format!("value {} has a zero layout stride", value.id));
    }
    if value.layout.kind == LayoutKind::Contiguous
        && value.layout.strides != contiguous_strides(&value.shape.dimensions)
    {
        return Err(format!("value {} has invalid contiguous strides", value.id));
    }
    let last_offset = value
        .shape
        .dimensions
        .iter()
        .zip(&value.layout.strides)
        .try_fold(0u64, |offset, (extent, stride)| {
            offset.checked_add((extent - 1).checked_mul(*stride)?)
        })
        .ok_or_else(|| format!("value {} layout address span overflows", value.id))?;
    if last_offset >= MAX_TENSOR_ELEMENTS {
        return Err(format!(
            "value {} layout address span exceeds the supported bound",
            value.id
        ));
    }
    Ok(())
}

fn contiguous_strides(dimensions: &[u64]) -> Vec<u64> {
    let mut strides = vec![1u64; dimensions.len()];
    for index in (0..dimensions.len().saturating_sub(1)).rev() {
        strides[index] = strides[index + 1] * dimensions[index + 1];
    }
    strides
}

pub fn inferred_output_shape(
    operator: &Operator,
    index: &ProgramIndex<'_>,
) -> Result<TensorShape, String> {
    let input_shapes = operator
        .inputs
        .iter()
        .map(|input| {
            index
                .values
                .get(input.value.as_str())
                .map(|value| &value.shape)
                .ok_or_else(|| format!("unknown input value {}", input.value))
        })
        .collect::<Result<Vec<_>, _>>()?;

    match &operator.kind {
        OperatorKind::Pointwise => broadcast_shape(&input_shapes),
        OperatorKind::Copy => {
            if input_shapes.len() != 1 {
                return Err("copy requires exactly one input".into());
            }
            Ok(input_shapes[0].clone())
        }
        OperatorKind::Reduction { axes, keep_dims } => {
            if input_shapes.len() != 1 {
                return Err("reduction requires exactly one input".into());
            }
            let rank = input_shapes[0].dimensions.len();
            let mut axes_seen = HashSet::with_capacity(axes.len());
            if axes.is_empty()
                || axes
                    .iter()
                    .any(|axis| *axis >= rank || !axes_seen.insert(*axis))
            {
                return Err(
                    "reduction axes must be nonempty, unique, and within input rank".into(),
                );
            }
            let dimensions = input_shapes[0]
                .dimensions
                .iter()
                .enumerate()
                .filter_map(|(axis, extent)| {
                    if axes_seen.contains(&axis) {
                        keep_dims.then_some(1)
                    } else {
                        Some(*extent)
                    }
                })
                .collect();
            Ok(TensorShape { dimensions })
        }
    }
}

pub fn broadcast_shape(shapes: &[&TensorShape]) -> Result<TensorShape, String> {
    if shapes.is_empty() {
        return Err("pointwise operator requires at least one input".into());
    }
    let rank = shapes
        .iter()
        .map(|shape| shape.dimensions.len())
        .max()
        .unwrap_or(0);
    let mut dimensions = Vec::with_capacity(rank);
    for offset in 0..rank {
        let mut result = 1u64;
        for shape in shapes {
            let extent = shape
                .dimensions
                .len()
                .checked_sub(offset + 1)
                .and_then(|index| shape.dimensions.get(index))
                .copied()
                .unwrap_or(1);
            if result != 1 && extent != 1 && result != extent {
                return Err(format!(
                    "input shapes are not broadcast-compatible at trailing axis {offset}"
                ));
            }
            result = result.max(extent);
        }
        dimensions.push(result);
    }
    dimensions.reverse();
    Ok(TensorShape { dimensions })
}
