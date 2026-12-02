async fn generated_flow() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<u8>();
    macro_rules! publish { () => { tx.send(1) }; }
    publish!();
}
