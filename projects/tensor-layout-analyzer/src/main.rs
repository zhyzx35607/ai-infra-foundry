use serde_json::{json, Value};
use std::io::{self, BufRead};
use tensor_layout_analyzer::{AccessPattern, DType, MemoryFormat, Prediction, TensorLayout};

fn number(value: &Value, field: &str) -> Result<u64, String> {
    value
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("invalid_field:{field}"))
}
fn numbers(value: &Value, field: &str) -> Result<Vec<u64>, String> {
    value
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("invalid_field:{field}"))?
        .iter()
        .map(|v| v.as_u64().ok_or_else(|| format!("invalid_field:{field}")))
        .collect()
}
fn dtype(value: &Value) -> Result<DType, String> {
    match value.get("dtype").and_then(Value::as_str) {
        Some("bool") => Ok(DType::Bool),
        Some("i8") => Ok(DType::I8),
        Some("u8") => Ok(DType::U8),
        Some("f16") => Ok(DType::F16),
        Some("bf16") => Ok(DType::BF16),
        Some("i32") => Ok(DType::I32),
        Some("f32") => Ok(DType::F32),
        Some("i64") => Ok(DType::I64),
        Some("f64") => Ok(DType::F64),
        _ => Err("unsupported_dtype".into()),
    }
}
fn layout_json(layout: &TensorLayout) -> Value {
    let format = match layout.format {
        MemoryFormat::RowMajor => "row_major",
        MemoryFormat::ColumnMajor => "column_major",
        MemoryFormat::Explicit => "explicit",
    };
    let dtype = match layout.dtype {
        DType::Bool => "bool",
        DType::I8 => "i8",
        DType::U8 => "u8",
        DType::F16 => "f16",
        DType::BF16 => "bf16",
        DType::I32 => "i32",
        DType::F32 => "f32",
        DType::I64 => "i64",
        DType::F64 => "f64",
    };
    json!({"shape":layout.shape,"strides":layout.strides,"dtype":dtype,"format":format,
        "numel":layout.numel().ok(),"byte_size":layout.byte_size().ok(),"storage_bytes":layout.storage_bytes().ok(),
        "row_major_contiguous":layout.is_contiguous(MemoryFormat::RowMajor),
        "column_major_contiguous":layout.is_contiguous(MemoryFormat::ColumnMajor)})
}
fn prediction(p: Prediction) -> Value {
    json!({"requires_copy":p.requires_copy,"reason":p.reason,"layout":layout_json(&p.layout)})
}
fn process(req: Value) -> Value {
    let version = req.get("version").and_then(Value::as_u64);
    if version != Some(1) {
        return json!({"version":1,"ok":false,"error":{"code":"unsupported_version","message":"version must be 1"}});
    }
    let result = (|| -> Result<Value, String> {
        let shape = numbers(&req, "shape")?;
        let dtype = dtype(&req)?;
        let lv = req.get("layout").ok_or("missing_field:layout")?;
        let layout = match lv.get("kind").and_then(Value::as_str) {
            Some("row_major") => TensorLayout::row_major(shape, dtype),
            Some("column_major") => TensorLayout::column_major(shape, dtype),
            Some("strided") => TensorLayout::explicit(shape, numbers(lv, "strides")?, dtype),
            _ => return Err("invalid_field:layout.kind".into()),
        }
        .map_err(|e| format!("layout_error:{e}"))?;
        let op = req.get("operation").ok_or("missing_field:operation")?;
        let kind = op
            .get("kind")
            .and_then(Value::as_str)
            .ok_or("invalid_field:operation.kind")?;
        let out = match kind {
            "analyze" => {
                json!({"requires_copy":false,"reason":"analysis_only","layout":layout_json(&layout)})
            }
            "reshape" => prediction(
                layout
                    .reshape(numbers(op, "shape")?)
                    .map_err(|e| format!("operation_error:{e}"))?,
            ),
            "permute" => {
                let axes: Vec<usize> = numbers(op, "axes")?
                    .into_iter()
                    .map(|n| {
                        usize::try_from(n).map_err(|_| "invalid_field:operation.axes".to_string())
                    })
                    .collect::<Result<_, _>>()?;
                prediction(
                    layout
                        .permute(&axes)
                        .map_err(|e| format!("operation_error:{e}"))?,
                )
            }
            "slice" => {
                let axis = usize::try_from(number(op, "axis")?)
                    .map_err(|_| "invalid_field:operation.axis")?;
                let start = number(op, "start")?;
                let end = number(op, "end")?;
                let step = op.get("step").and_then(Value::as_u64).unwrap_or(1);
                if step == 0 {
                    return Err("invalid_field:operation.step".into());
                }
                let length = if end < start {
                    return Err("invalid_field:operation.end".into());
                } else if end == start {
                    0
                } else {
                    (end - start - 1) / step + 1
                };
                prediction(
                    layout
                        .slice(axis, start, length, step)
                        .map_err(|e| format!("operation_error:{e}"))?,
                )
            }
            "batch" => prediction(
                layout
                    .split_batch(number(op, "count")?)
                    .map_err(|e| format!("operation_error:{e}"))?,
            ),
            "broadcast_batch" => prediction(
                layout
                    .broadcast_batch(number(op, "count")?)
                    .map_err(|e| format!("operation_error:{e}"))?,
            ),
            "estimate" => {
                let origin = op
                    .get("origin")
                    .map(|_| numbers(op, "origin"))
                    .transpose()?
                    .unwrap_or_else(|| vec![0; layout.rank()]);
                let pattern = AccessPattern {
                    tile_shape: numbers(op, "tile_shape")?,
                    memory_transaction_bytes: number(op, "memory_transaction_bytes")?,
                    cache_line_bytes: number(op, "cache_line_bytes")?,
                    copy_if_non_contiguous: op
                        .get("copy_if_non_contiguous")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                };
                serde_json::to_value(
                    layout
                        .estimate_access(&origin, &pattern)
                        .map_err(|e| format!("operation_error:{e}"))?,
                )
                .map_err(|e| e.to_string())?
            }
            _ => return Err("unsupported_operation".into()),
        };
        Ok(out)
    })();
    match result {
        Ok(value) => json!({"version":1,"ok":true,"result":value}),
        Err(message) => {
            let code = message.split(':').next().unwrap_or("invalid_request");
            json!({"version":1,"ok":false,"error":{"code":code,"message":message}})
        }
    }
}
fn main() {
    for line in io::stdin().lock().lines() {
        match line {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => {
                let response = match serde_json::from_str::<Value>(&line) {
                    Ok(value) => process(value),
                    Err(error) => {
                        json!({"version":1,"ok":false,"error":{"code":"invalid_json","message":error.to_string()}})
                    }
                };
                println!("{}", response);
            }
            Err(error) => {
                eprintln!("failed to read input: {error}");
                break;
            }
        }
    }
}
