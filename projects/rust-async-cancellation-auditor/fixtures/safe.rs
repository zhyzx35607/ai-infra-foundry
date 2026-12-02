async fn safe(lock: &std::sync::Mutex<Vec<u8>>) {
    {
        let _guard = lock.lock().unwrap();
    }
    wait().await;
    return;
}
async fn wait() {}
