use serde::{Deserialize, Serialize};
use sparse_matrix_engine::{plan, Coo, Csc, Csr, Workload};
use std::io::{self, Read};
#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum Request {
    Convert {
        format: String,
        rows: usize,
        cols: usize,
        entries: Vec<(usize, usize, f64)>,
        max_entries: usize,
    },
    Execute {
        matrix: Csr,
        vector: Vec<f64>,
        max_entries: usize,
    },
    Plan {
        rows: usize,
        cols: usize,
        nnz: usize,
        workload: Workload,
    },
    Benchmark {
        rows: usize,
        cols: usize,
        nnz: usize,
        workload: Workload,
    },
}
#[derive(Serialize)]
struct Conversion {
    coo: Coo,
    csr: Csr,
    csc: Csc,
}
fn run(req: Request) -> Result<serde_json::Value, String> {
    match req {
        Request::Convert {
            format,
            rows,
            cols,
            entries,
            max_entries,
        } => {
            if format != "all" && format != "csr" && format != "csc" {
                return Err("format must be all, csr, or csc".into());
            }
            let coo = Coo::new(rows, cols, entries, max_entries).map_err(|e| e.to_string())?;
            let csr = coo.to_csr(max_entries).map_err(|e| e.to_string())?;
            let csc = coo.to_csc(max_entries).map_err(|e| e.to_string())?;
            Ok(serde_json::to_value(Conversion { coo, csr, csc }).unwrap())
        }
        Request::Execute {
            matrix,
            vector,
            max_entries,
        } => {
            let result = matrix
                .spmv(&vector, max_entries)
                .map_err(|e| e.to_string())?;
            Ok(
                serde_json::json!({"result":result,"transpose":matrix.transpose(max_entries).map_err(|e|e.to_string())?}),
            )
        }
        Request::Plan {
            rows,
            cols,
            nnz,
            workload,
        }
        | Request::Benchmark {
            rows,
            cols,
            nnz,
            workload,
        } => Ok(
            serde_json::to_value(plan(rows, cols, nnz, &workload).map_err(|e| e.to_string())?)
                .unwrap(),
        ),
    }
}
fn main() {
    let mut s = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut s) {
        eprintln!("{e}");
        std::process::exit(2)
    }
    let out = std::panic::catch_unwind(|| {
        let req: Request = serde_json::from_str(&s).map_err(|e| e.to_string())?;
        run(req)
    });
    match out {
        Ok(Ok(v)) => println!("{v}"),
        Ok(Err(e)) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
        Err(_) => {
            eprintln!("internal error");
            std::process::exit(2)
        }
    }
}
