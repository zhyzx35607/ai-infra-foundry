use columnar_query_core::{evaluate, selection, Batch, Column, Compare, Expr, Scalar, Values};
use std::time::Instant;

fn main() {
    const ROWS: usize = 1_000_000;
    for null_percent in [0usize, 10, 50] {
        let values: Vec<i64> = (0..ROWS).map(|i| ((i * 7919) % 100_003) as i64).collect();
        let validity: Vec<bool> = (0..ROWS).map(|i| i % 100 < 100 - null_percent).collect();
        let expr = Expr::Compare {
            column: "value".into(),
            cmp: Compare::Gt,
            value: Scalar::I64(50_000),
        };
        for batch_size in [256usize, 4096, 65_536] {
            let start = Instant::now();
            let mut vector_count = 0;
            for offset in (0..ROWS).step_by(batch_size) {
                let end = (offset + batch_size).min(ROWS);
                let part = Batch::try_new(vec![Column::new(
                    "value",
                    Values::I64(values[offset..end].to_vec()),
                    validity[offset..end].to_vec(),
                )
                .unwrap()])
                .unwrap();
                vector_count += selection(&evaluate(&part, &expr).unwrap()).len();
            }
            let vector_ns = start.elapsed().as_nanos();
            let start = Instant::now();
            let scalar_count = values
                .iter()
                .zip(&validity)
                .filter(|(v, valid)| **valid && **v > 50_000)
                .count();
            let scalar_ns = start.elapsed().as_nanos();
            assert_eq!(vector_count, scalar_count);
            println!("batch_size={batch_size},null_percent={null_percent},rows={ROWS},selected={vector_count},vector_ns={vector_ns},scalar_ns={scalar_ns}");
        }
    }
}
