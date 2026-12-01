use serde_json::{json, Value};
use std::{
    net::TcpListener as StdListener,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

struct Gateway(Child);
impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn forwards_and_caches_real_http_upstream_response() {
    let upstream = StdListener::bind("127.0.0.1:0").unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    drop(upstream);
    let gateway = StdListener::bind("127.0.0.1:0").unwrap();
    let gateway_addr = gateway.local_addr().unwrap();
    drop(gateway);
    let mock = tokio::spawn(async move {
        use axum::{routing::post, Json, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let hits = Arc::new(AtomicUsize::new(0));
        let handler_hits = hits.clone();
        let app=Router::new().route("/v1/chat/completions",post(move |Json(_):Json<Value>|{handler_hits.fetch_add(1,Ordering::SeqCst);async{Json(json!({"id":"r1","model":"mock","choices":[{"message":{"role":"assistant","content":"hello"}}],"usage":{"prompt_tokens":7,"completion_tokens":4,"total_tokens":11}}))}}));
        let listener = tokio::net::TcpListener::bind(upstream_addr).await.unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        hits
    });
    let config = json!({"listen":gateway_addr.to_string(),"upstreams":[{"name":"mock","base_url":format!("http://{upstream_addr}"),"weight":1}],"max_retries":0,"cache_capacity":8,"rate_per_second":100.0,"rate_burst":100.0});
    let child = Command::new(env!("CARGO_BIN_EXE_astra-gateway"))
        .env("ASTRA_CONFIG", config.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _gateway = Gateway(child);
    let client = reqwest::Client::new();
    let url = format!("http://{gateway_addr}/v1/chat/completions");
    let payload = json!({"model":"mock","messages":[{"role":"user","content":"hello"}]});
    let mut result = Value::Null;
    for _ in 0..40 {
        if let Ok(response) = client.post(&url).json(&payload).send().await {
            if response.status().is_success() {
                result = response.json().await.unwrap();
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(result["choices"][0]["message"]["content"], "hello");
    let cached: Value = client
        .post(&url)
        .json(&payload)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cached["id"], "r1");
    let hits = mock.await.unwrap();
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}
