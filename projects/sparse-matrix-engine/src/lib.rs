use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Dimensions,
    Bounds,
    NonFinite,
    Index,
    Pointer,
    Ordering,
    Limit,
    Overflow,
    Workload,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Coo {
    pub rows: usize,
    pub cols: usize,
    pub entries: Vec<(usize, usize, f64)>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Csr {
    pub rows: usize,
    pub cols: usize,
    pub indptr: Vec<usize>,
    pub indices: Vec<usize>,
    pub data: Vec<f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Csc {
    pub rows: usize,
    pub cols: usize,
    pub indptr: Vec<usize>,
    pub indices: Vec<usize>,
    pub data: Vec<f64>,
}

fn check_shape(rows: usize, cols: usize, limit: usize) -> Result<(), Error> {
    if rows.checked_mul(cols).ok_or(Error::Overflow)? > limit {
        return Err(Error::Limit);
    }
    Ok(())
}
impl Coo {
    pub fn new(
        rows: usize,
        cols: usize,
        entries: Vec<(usize, usize, f64)>,
        max_entries: usize,
    ) -> Result<Self, Error> {
        check_shape(rows, cols, usize::MAX)?;
        if entries.len() > max_entries {
            return Err(Error::Limit);
        }
        for &(r, c, v) in &entries {
            if r >= rows || c >= cols {
                return Err(Error::Bounds);
            }
            if !v.is_finite() {
                return Err(Error::NonFinite);
            }
        }
        Ok(Self {
            rows,
            cols,
            entries,
        })
    }
    pub fn canonical(&self) -> Result<Self, Error> {
        let mut sums = BTreeMap::<(usize, usize), f64>::new();
        for &(r, c, v) in &self.entries {
            let x = sums.entry((r, c)).or_default();
            *x += v;
            if !x.is_finite() {
                return Err(Error::NonFinite);
            }
        }
        Ok(Self {
            rows: self.rows,
            cols: self.cols,
            entries: sums
                .into_iter()
                .filter_map(|((r, c), v)| (v != 0.0).then_some((r, c, v)))
                .collect(),
        })
    }
    pub fn to_csr(&self, limit: usize) -> Result<Csr, Error> {
        let c = self.canonical()?;
        if c.entries.len() > limit {
            return Err(Error::Limit);
        }
        let mut ptr = vec![0; c.rows.checked_add(1).ok_or(Error::Overflow)?];
        for &(r, _, _) in &c.entries {
            ptr[r + 1] += 1
        }
        for i in 0..c.rows {
            ptr[i + 1] += ptr[i]
        }
        let mut indices = Vec::with_capacity(c.entries.len());
        let mut data = Vec::with_capacity(c.entries.len());
        for (_, col, v) in c.entries {
            indices.push(col);
            data.push(v)
        }
        Ok(Csr {
            rows: c.rows,
            cols: c.cols,
            indptr: ptr,
            indices,
            data,
        })
    }
    pub fn to_csc(&self, limit: usize) -> Result<Csc, Error> {
        let c = self.canonical()?;
        if c.entries.len() > limit {
            return Err(Error::Limit);
        }
        let mut e = c.entries;
        e.sort_by_key(|&(r, col, _)| (col, r));
        let mut ptr = vec![0; c.cols.checked_add(1).ok_or(Error::Overflow)?];
        for &(_, col, _) in &e {
            ptr[col + 1] += 1
        }
        for i in 0..c.cols {
            ptr[i + 1] += ptr[i]
        }
        Ok(Csc {
            rows: c.rows,
            cols: c.cols,
            indptr: ptr,
            indices: e.iter().map(|x| x.0).collect(),
            data: e.iter().map(|x| x.2).collect(),
        })
    }
}
impl Csr {
    pub fn validate(&self, limit: usize) -> Result<(), Error> {
        check_shape(self.rows, self.cols, usize::MAX)?;
        if self.data.len() > limit {
            return Err(Error::Limit);
        }
        if self.indices.len() != self.data.len() {
            return Err(Error::Index);
        }
        if self.indptr.len() != self.rows.checked_add(1).ok_or(Error::Overflow)?
            || self.indptr.first() != Some(&0)
            || self.indptr.last() != Some(&self.data.len())
        {
            return Err(Error::Pointer);
        }
        for r in 0..self.rows {
            let a = self.indptr[r];
            let b = self.indptr[r + 1];
            if a > b || b > self.data.len() {
                return Err(Error::Pointer);
            }
            let mut prev = None;
            for k in a..b {
                let col = self.indices[k];
                if col >= self.cols {
                    return Err(Error::Bounds);
                }
                if prev.is_some_and(|p| p >= col) {
                    return Err(Error::Ordering);
                }
                prev = Some(col);
                if !self.data[k].is_finite() {
                    return Err(Error::NonFinite);
                }
            }
        }
        Ok(())
    }
    pub fn to_coo(&self, limit: usize) -> Result<Coo, Error> {
        self.validate(limit)?;
        let mut e = Vec::with_capacity(self.data.len());
        for r in 0..self.rows {
            for k in self.indptr[r]..self.indptr[r + 1] {
                e.push((r, self.indices[k], self.data[k]))
            }
        }
        Coo::new(self.rows, self.cols, e, limit)
    }
    pub fn to_csc(&self, limit: usize) -> Result<Csc, Error> {
        self.to_coo(limit)?.to_csc(limit)
    }
    pub fn spmv(&self, x: &[f64], limit: usize) -> Result<Vec<f64>, Error> {
        self.validate(limit)?;
        if x.len() != self.cols {
            return Err(Error::Dimensions);
        }
        if x.iter().any(|v| !v.is_finite()) {
            return Err(Error::NonFinite);
        }
        let mut y = vec![0.0; self.rows];
        for r in 0..self.rows {
            let mut sum = 0.0;
            for k in self.indptr[r]..self.indptr[r + 1] {
                sum += self.data[k] * x[self.indices[k]]
            }
            if !sum.is_finite() {
                return Err(Error::NonFinite);
            }
            y[r] = sum
        }
        Ok(y)
    }
    pub fn transpose(&self, limit: usize) -> Result<Csr, Error> {
        self.to_coo(limit)?.to_csc(limit).map(|c| Csr {
            rows: c.cols,
            cols: c.rows,
            indptr: c.indptr,
            indices: c.indices,
            data: c.data,
        })
    }
}
impl Csc {
    pub fn validate(&self, limit: usize) -> Result<(), Error> {
        let t = Csr {
            rows: self.cols,
            cols: self.rows,
            indptr: self.indptr.clone(),
            indices: self.indices.clone(),
            data: self.data.clone(),
        };
        t.validate(limit)
    }
    pub fn to_coo(&self, limit: usize) -> Result<Coo, Error> {
        self.validate(limit)?;
        let mut e = Vec::with_capacity(self.data.len());
        for c in 0..self.cols {
            for k in self.indptr[c]..self.indptr[c + 1] {
                e.push((self.indices[k], c, self.data[k]))
            }
        }
        Coo::new(self.rows, self.cols, e, limit)
    }
    pub fn to_csr(&self, limit: usize) -> Result<Csr, Error> {
        self.to_coo(limit)?.to_csr(limit)
    }
    pub fn transpose(&self, limit: usize) -> Result<Csc, Error> {
        self.to_csr(limit).map(|c| Csc {
            rows: c.cols,
            cols: c.rows,
            indptr: c.indptr,
            indices: c.indices,
            data: c.data,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub spmv: usize,
    pub transpose: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub format: String,
    pub storage_bytes: usize,
    pub operation_cost: u128,
    pub total_cost: u128,
}
#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub selected: String,
    pub candidates: Vec<Candidate>,
}
pub fn plan(rows: usize, cols: usize, nnz: usize, w: &Workload) -> Result<Plan, Error> {
    if nnz > rows.checked_mul(cols).ok_or(Error::Overflow)? {
        return Err(Error::Workload);
    }
    let ptr_csr = rows.checked_add(1).ok_or(Error::Overflow)?;
    let ptr_csc = cols.checked_add(1).ok_or(Error::Overflow)?;
    let csr = nnz
        .checked_mul(16)
        .and_then(|x| x.checked_add(ptr_csr * 8))
        .ok_or(Error::Overflow)?;
    let csc = nnz
        .checked_mul(16)
        .and_then(|x| x.checked_add(ptr_csc * 8))
        .ok_or(Error::Overflow)?;
    let coo = nnz.checked_mul(24).ok_or(Error::Overflow)?;
    let mut candidates = Vec::new();
    for (name, bytes, spmv, trans) in [
        (
            "coo",
            coo,
            nnz as u128 + rows as u128,
            nnz as u128 + cols as u128,
        ),
        (
            "csr",
            csr,
            nnz as u128 + rows as u128,
            nnz as u128 + cols as u128,
        ),
        (
            "csc",
            csc,
            nnz as u128 + cols as u128,
            nnz as u128 + rows as u128,
        ),
    ] {
        let op = (w.spmv as u128) * spmv + (w.transpose as u128) * trans;
        let total = bytes as u128 + op;
        candidates.push(Candidate {
            format: name.into(),
            storage_bytes: bytes,
            operation_cost: op,
            total_cost: total,
        })
    }
    let selected = candidates
        .iter()
        .min_by_key(|c| c.total_cost)
        .unwrap()
        .format
        .clone();
    Ok(Plan {
        selected,
        candidates,
    })
}
