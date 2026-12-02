use sparse_matrix_engine::{plan, Coo, Workload};
#[test]
fn conversion_kernels_match_dense_reference() {
    let coo = Coo::new(2, 3, vec![(0, 1, 2.0), (1, 0, 4.0), (0, 1, 3.0)], 8).unwrap();
    let csr = coo.to_csr(8).unwrap();
    assert_eq!(
        csr.to_coo(8).unwrap().entries,
        vec![(0, 1, 5.0), (1, 0, 4.0)]
    );
    assert_eq!(csr.to_csc(8).unwrap().to_csr(8).unwrap(), csr);
    assert_eq!(csr.spmv(&[2.0, 3.0, 9.0], 8).unwrap(), vec![15.0, 8.0]);
    let t = csr.transpose(8).unwrap();
    assert_eq!((t.rows, t.cols), (3, 2));
    assert_eq!(t.spmv(&[2.0, 3.0], 8).unwrap(), vec![12.0, 10.0, 0.0]);
}
#[test]
fn planner_accounts_for_shape_and_workload() {
    let row = plan(
        1000,
        4,
        10,
        &Workload {
            spmv: 100,
            transpose: 0,
        },
    )
    .unwrap();
    let col = plan(
        4,
        1000,
        10,
        &Workload {
            spmv: 100,
            transpose: 0,
        },
    )
    .unwrap();
    assert_eq!(row.candidates.len(), 3);
    assert_ne!(row.selected, col.selected);
    assert!(row.candidates.iter().all(|c| c.storage_bytes > 0));
}
#[test]
fn enforces_input_limits_and_validation() {
    assert!(Coo::new(2, 2, vec![(0, 0, 1.0)], 0).is_err());
    let c = Coo::new(1, 1, vec![(0, 0, 1.0)], 1)
        .unwrap()
        .to_csr(1)
        .unwrap();
    let mut bad = c.clone();
    bad.indptr[1] = 2;
    assert!(bad.spmv(&[1.0], 1).is_err());
}
