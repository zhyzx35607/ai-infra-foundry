use tokio::sync::mpsc;

async fn risky() {
    let (tx, _rx) = mpsc::unbounded_channel::<u8>();
    tokio::spawn(async move {
        loop {
            if tx.send(1).is_err() { break; }
        }
    });
}

async fn detached_stream() {
    tokio::spawn(async move {
        let _all = futures::stream::iter(0..10).collect::<Vec<_>>().await;
    });
}

async fn intentionally_suppressed() {
    // backpressure:ignore
    let (_tx, _rx) = mpsc::unbounded_channel::<u8>();
}

async fn consume<T>(_value: T) {}
