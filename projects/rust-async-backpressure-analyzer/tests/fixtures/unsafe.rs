async fn unsafe_worker() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<u8>();
    loop {
        let _ = tx.send(1);
    }
}

async fn bounded_worker() {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<u8>(8);
    tx.send(1).await.unwrap();
    let _ = rx.recv().await;
}
