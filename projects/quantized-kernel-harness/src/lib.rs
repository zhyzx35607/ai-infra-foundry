use serde::Serialize;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Quantization { Int4, Int8 }

impl Quantization {
    fn bounds(self) -> (i8, i8) { match self { Self::Int4 => (-8, 7), Self::Int8 => (-128, 127) } }
}

#[derive(Debug, Clone, PartialEq)]
pub enum QuantError { Shape, Stride, Scale, DataLength, Index }

#[derive(Debug, Clone)]
pub struct PackedTensor {
    pub rows: usize,
    pub cols: usize,
    pub row_stride: usize,
    pub quantization: Quantization,
    pub scales: Vec<f32>,
    pub per_channel: bool,
    data: Vec<u8>,
}

impl PackedTensor {
    pub fn quantize(values: &[f32], rows: usize, cols: usize, quantization: Quantization, scales: Vec<f32>, per_channel: bool) -> Result<(Self, usize), QuantError> {
        if rows == 0 || cols == 0 { return Err(QuantError::Shape); }
        if values.len() != rows.checked_mul(cols).ok_or(QuantError::Shape)? { return Err(QuantError::DataLength); }
        let scale_count = if per_channel { cols } else { 1 };
        if scales.len() != scale_count || scales.iter().any(|s| !s.is_finite() || *s <= 0.0) { return Err(QuantError::Scale); }
        let (lo, hi) = quantization.bounds();
        let mut bytes = Vec::with_capacity(values.len().div_ceil(2));
        let mut pending = None;
        let mut saturated = 0;
        for (index, value) in values.iter().enumerate() {
            if !value.is_finite() { return Err(QuantError::DataLength); }
            let scale = scales[if per_channel { index % cols } else { 0 }];
            let raw = (value / scale).round();
            let q = raw.clamp(lo as f32, hi as f32) as i8;
            if raw < lo as f32 || raw > hi as f32 { saturated += 1; }
            let byte = if quantization == Quantization::Int4 { (q as u8) & 0x0f } else { q as u8 };
            if quantization == Quantization::Int4 {
                if let Some(low) = pending.take() { bytes.push(low | (byte << 4)); } else { pending = Some(byte); }
            } else { bytes.push(byte); }
        }
        if let Some(low) = pending { bytes.push(low); }
        Ok((Self { rows, cols, row_stride: cols, quantization, scales, per_channel, data: bytes }, saturated))
    }

    pub fn from_packed(rows: usize, cols: usize, row_stride: usize, quantization: Quantization, scales: Vec<f32>, per_channel: bool, data: Vec<u8>) -> Result<Self, QuantError> {
        if rows == 0 || cols == 0 { return Err(QuantError::Shape); }
        if row_stride < cols { return Err(QuantError::Stride); }
        let count = row_stride.checked_mul(rows).ok_or(QuantError::Shape)?;
        if data.len() != if quantization == Quantization::Int4 { count.div_ceil(2) } else { count } { return Err(QuantError::DataLength); }
        if scales.len() != if per_channel { cols } else { 1 } || scales.iter().any(|s| !s.is_finite() || *s <= 0.0) { return Err(QuantError::Scale); }
        Ok(Self { rows, cols, row_stride, quantization, scales, per_channel, data })
    }

    pub fn dequantize(&self, row: usize, col: usize) -> Result<f32, QuantError> {
        if row >= self.rows || col >= self.cols { return Err(QuantError::Index); }
        let idx = row * self.row_stride + col;
        let q = if self.quantization == Quantization::Int4 {
            let nibble = if idx.is_multiple_of(2) { self.data[idx / 2] & 0x0f } else { self.data[idx / 2] >> 4 };
            if nibble & 8 != 0 { (nibble as i8) | !0x0f } else { nibble as i8 }
        } else { self.data[idx] as i8 };
        Ok(q as f32 * self.scales[if self.per_channel { col } else { 0 }])
    }

    pub fn packed_bytes(&self) -> &[u8] { &self.data }
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorReport { pub elements: usize, pub max_absolute_error: f64, pub mean_absolute_error: f64, pub max_relative_error: f64, pub saturated_values: usize }

#[derive(Debug, Clone, Serialize)]
pub struct WorkloadResult { pub name: String, pub rows: usize, pub inner: usize, pub cols: usize, pub accuracy: ErrorReport, pub quantized_matmul_ns: u128, pub reference_matmul_ns: u128, pub operations: u64 }

pub fn matmul_reference(a: &[f32], b: &[f32], m: usize, k: usize, n: usize) -> Result<Vec<f32>, QuantError> {
    if m == 0 || k == 0 || n == 0 || a.len() != m.checked_mul(k).ok_or(QuantError::Shape)? || b.len() != k.checked_mul(n).ok_or(QuantError::Shape)? { return Err(QuantError::Shape); }
    let mut out = vec![0.0; m * n];
    for i in 0..m { for p in 0..k { let av = a[i*k+p]; for j in 0..n { out[i*n+j] += av * b[p*n+j]; } } }
    Ok(out)
}

pub fn matmul_packed(a: &PackedTensor, b: &PackedTensor) -> Result<Vec<f32>, QuantError> {
    if a.cols != b.rows { return Err(QuantError::Shape); }
    let mut out = vec![0.0; a.rows * b.cols];
    for i in 0..a.rows { for p in 0..a.cols { let av = a.dequantize(i,p)?; for j in 0..b.cols { out[i*b.cols+j] += av * b.dequantize(p,j)?; } } }
    Ok(out)
}

pub fn compare(reference: &[f32], actual: &[f32], saturated_values: usize) -> Result<ErrorReport, QuantError> {
    if reference.len() != actual.len() || reference.is_empty() { return Err(QuantError::Shape); }
    let mut max_absolute_error: f64 = 0.0; let mut mean = 0.0; let mut max_relative_error: f64 = 0.0;
    for (&r, &a) in reference.iter().zip(actual) {
        let abs = (r as f64 - a as f64).abs(); max_absolute_error = max_absolute_error.max(abs); mean += abs;
        let rel = if r == 0.0 { if a == 0.0 { 0.0 } else { abs } } else { abs / (r as f64).abs() };
        max_relative_error = max_relative_error.max(rel);
    }
    Ok(ErrorReport { elements: reference.len(), max_absolute_error, mean_absolute_error: mean / reference.len() as f64, max_relative_error, saturated_values })
}

pub fn run_workload(name: &str, m: usize, k: usize, n: usize, bits: Quantization, scale: f32, per_channel: bool) -> Result<WorkloadResult, QuantError> {
    let a: Vec<f32> = (0..m*k).map(|i| (((i * 37 + 11) % 101) as f32 - 50.0) / 37.0).collect();
    let b: Vec<f32> = (0..k*n).map(|i| (((i * 19 + 7) % 89) as f32 - 44.0) / 41.0).collect();
    let scales_a = vec![scale; if per_channel { k } else { 1 }];
    let scales_b = vec![scale; if per_channel { n } else { 1 }];
    let (qa, sat_a) = PackedTensor::quantize(&a,m,k,bits,scales_a,per_channel)?;
    let (qb, sat_b) = PackedTensor::quantize(&b,k,n,bits,scales_b,per_channel)?;
    let start = Instant::now(); let qout = matmul_packed(&qa,&qb)?; let q_ns = start.elapsed().as_nanos();
    let da: Vec<f32> = (0..m).flat_map(|i|(0..k).map({let qa=&qa; move |j|qa.dequantize(i,j).unwrap()})).collect();
    let db: Vec<f32> = (0..k).flat_map(|i|(0..n).map({let qb=&qb; move |j|qb.dequantize(i,j).unwrap()})).collect();
    let start = Instant::now(); let reference = matmul_reference(&da,&db,m,k,n)?; let ref_ns = start.elapsed().as_nanos();
    let accuracy = compare(&reference,&qout,sat_a+sat_b)?;
    Ok(WorkloadResult { name:name.to_owned(),rows:m,inner:k,cols:n,accuracy,quantized_matmul_ns:q_ns,reference_matmul_ns:ref_ns,operations:(2*m*k*n) as u64 })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_int4_round_trip_and_validation() {
        let (t,sat)=PackedTensor::quantize(&[-8.0,-1.0,0.0,7.0,9.0],1,5,Quantization::Int4,vec![1.0],false).unwrap();
        assert_eq!(sat,1); assert_eq!(t.dequantize(0,0).unwrap(),-8.0); assert_eq!(t.dequantize(0,4).unwrap(),7.0);
        assert!(matches!(PackedTensor::from_packed(1,2,2,Quantization::Int8,vec![0.0],false,vec![1,2]),Err(QuantError::Scale)));
    }
    #[test]
    fn per_channel_scales_and_matmul_errors() {
        let (t,_)=PackedTensor::quantize(&[2.0,4.0],1,2,Quantization::Int8,vec![1.0,2.0],true).unwrap();
        assert_eq!(t.dequantize(0,0).unwrap(),2.0); assert_eq!(t.dequantize(0,1).unwrap(),4.0);
        assert_eq!(matmul_reference(&[1.0],&[1.0],1,1,1).unwrap(),vec![1.0]);
    }
}
