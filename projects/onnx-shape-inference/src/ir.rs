use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Dim {
    Known(u64),
    Symbol(String),
    Expr(DimExpr),
    Unknown,
}

impl Dim {
    pub fn known(&self) -> Option<u64> {
        match self {
            Self::Known(value) => Some(*value),
            _ => None,
        }
    }

    pub fn is_conditional(&self) -> bool {
        matches!(self, Self::Expr(_))
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "expr", rename_all = "snake_case")]
pub enum DimExpr {
    Broadcast {
        left: Box<Dim>,
        right: Box<Dim>,
    },
    ConvOutput {
        input: Box<Dim>,
        kernel: Box<Dim>,
        stride: u64,
        pad_begin: u64,
        pad_end: u64,
        dilation: u64,
    },
    CeilDiv {
        value: Box<Dim>,
        divisor: u64,
    },
    Product {
        factors: Vec<Dim>,
    },
    Sum {
        terms: Vec<Dim>,
    },
    Quotient {
        numerator: Box<Dim>,
        denominator: Box<Dim>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    F16,
    Bf16,
    F32,
    F64,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    Bool,
    String,
}

impl Default for DType {
    fn default() -> Self {
        Self::F32
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub name: String,
    #[serde(default)]
    pub axis_order: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TensorType {
    pub dtype: DType,
    /// `None` means the rank is unknown. A dimension of `null` means only that
    /// one dimension is unknown; it does not make the rank unknown.
    pub shape: Option<Vec<Dim>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Layout>,
}

impl TensorType {
    pub fn unknown(dtype: DType) -> Self {
        Self {
            dtype,
            shape: None,
            layout: None,
        }
    }

    pub fn rank(&self) -> Option<usize> {
        self.shape.as_ref().map(Vec::len)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TensorConstant {
    pub dtype: DType,
    pub shape: Vec<u64>,
    #[serde(default)]
    pub values: Vec<Value>,
}

impl TensorConstant {
    pub fn tensor_type(&self) -> TensorType {
        TensorType {
            dtype: self.dtype.clone(),
            shape: Some(self.shape.iter().copied().map(Dim::Known).collect()),
            layout: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValueInfo {
    pub name: String,
    pub tensor: TensorType,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(default)]
    pub name: String,
    pub op: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub attributes: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub ir_version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub inputs: Vec<ValueInfo>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub initializers: BTreeMap<String, TensorConstant>,
    /// Optional declared type information for intermediate values. Inference
    /// replaces this map with the canonical inferred value table.
    #[serde(default)]
    pub value_info: BTreeMap<String, TensorType>,
}

#[derive(Clone, Debug)]
pub struct OperatorInput {
    pub tensor: TensorType,
    pub constant: Option<TensorConstant>,
}
