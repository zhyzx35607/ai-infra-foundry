use tokio::sync::mpsc;

async fn bounded_and_awaited() {
    let (tx, mut rx) = mpsc::channel::<u8>(32);
    let producer = tokio::spawn(async move {
        for value in 0..10 {
            if tx.send(value).await.is_err() { break; }
        }
    });
    while let Some(value) = rx.recv().await {
        consume(value).await;
    }
    let _ = producer.await;
}

async fn consume<T>(_value: T) {}
