async fn persist(lock: &std::sync::Mutex<Vec<u8>>) {
    let mut guard = lock.lock().unwrap();
    guard.push(1);
    wait().await;
}
async fn wait() {}
