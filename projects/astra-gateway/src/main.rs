use std::{
    collections::{HashMap, VecDeque},
    env,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use bytes::Bytes;
use futures_util::{stream, Stream, StreamExt};
use http_body_util::BodyExt;
use hyper_util::{
    client::legacy::{connect::HttpConnector, Client},
    rt::TokioExecutor,
};
use rand::Rng;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::sleep;
use tracing::{error, info};

#[derive(Clone, Deserialize)]
struct UpstreamConfig {
    name: String,
    base_url: String,
    #[serde(default = "default_weight")]
    weight: u32,
    #[serde(default)]
    api_key: Option<String>,
}
fn default_weight() -> u32 {
    1
}
#[derive(Clone, Deserialize)]
struct Config {
    #[serde(default = "default_listen")]
    listen: String,
    #[serde(default = "default_upstreams")]
    upstreams: Vec<UpstreamConfig>,
    #[serde(default = "default_retry")]
    max_retries: usize,
    #[serde(default = "default_cache")]
    cache_capacity: usize,
    #[serde(default = "default_rate")]
    rate_per_second: f64,
    #[serde(default = "default_burst")]
    rate_burst: f64,
}
fn default_listen() -> String {
    "0.0.0.0:8080".into()
}
fn default_upstreams() -> Vec<UpstreamConfig> {
    env::var("ASTRA_UPSTREAMS")
        .ok()
        .map(|v| serde_json::from_str(&v).unwrap_or_default())
        .unwrap_or_default()
}
fn default_retry() -> usize {
    2
}
fn default_cache() -> usize {
    512
}
fn default_rate() -> f64 {
    10.0
}
fn default_burst() -> f64 {
    20.0
}

#[derive(Default)]
struct Metrics {
    requests: u64,
    errors: u64,
    cache_hits: u64,
    retries: u64,
    tokens: u64,
    cost_usd: f64,
}
struct Bucket {
    tokens: f64,
    updated: Instant,
}
struct Circuit {
    failures: u32,
    opened: Option<Instant>,
}
#[derive(Default)]
struct ResponseCache {
    entries: HashMap<String, (Bytes, String)>,
    order: VecDeque<String>,
}

struct GatewayState {
    cfg: Config,
    client: Client<HttpConnector, Body>,
    cache: Mutex<ResponseCache>,
    buckets: Mutex<HashMap<String, Bucket>>,
    circuits: Mutex<HashMap<String, Circuit>>,
    metrics: Mutex<Metrics>,
}
impl GatewayState {
    fn new(cfg: Config) -> Self {
        Self {
            cfg,
            client: Client::builder(TokioExecutor::new()).build_http(),
            cache: Mutex::new(ResponseCache::default()),
            buckets: Mutex::new(HashMap::new()),
            circuits: Mutex::new(HashMap::new()),
            metrics: Mutex::new(Metrics::default()),
        }
    }
    fn allowed(&self, key: &str) -> bool {
        let mut map = self.buckets.lock().unwrap();
        let now = Instant::now();
        let b = map.entry(key.to_owned()).or_insert(Bucket {
            tokens: self.cfg.rate_burst,
            updated: now,
        });
        b.tokens = (b.tokens
            + now.duration_since(b.updated).as_secs_f64() * self.cfg.rate_per_second)
            .min(self.cfg.rate_burst);
        b.updated = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            true
        } else {
            false
        }
    }
    fn select_upstream(&self, _attempt: usize) -> Option<UpstreamConfig> {
        let total: u64 = self
            .cfg
            .upstreams
            .iter()
            .map(|u| u.weight.max(1) as u64)
            .sum();
        if total == 0 {
            return None;
        }
        let mut pick = rand::thread_rng().gen_range(0..total);
        for u in &self.cfg.upstreams {
            let w = u.weight.max(1) as u64;
            if pick < w {
                let circuit = self.circuits.lock().unwrap();
                let state = circuit.get(&u.name);
                let open = state
                    .and_then(|s| s.opened)
                    .map(|t| t.elapsed() < Duration::from_secs(20))
                    .unwrap_or(false);
                drop(circuit);
                if !open {
                    return Some(u.clone());
                }
            } else {
                pick -= w
            }
        }
        self.cfg
            .upstreams
            .iter()
            .find(|u| {
                self.circuits
                    .lock()
                    .unwrap()
                    .get(&u.name)
                    .and_then(|c| c.opened)
                    .map(|t| t.elapsed() >= Duration::from_secs(20))
                    .unwrap_or(true)
            })
            .cloned()
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter("info").init();
    let cfg = load_config();
    let addr: SocketAddr = cfg.listen.parse().expect("invalid ASTRA listen address");
    let state = Arc::new(GatewayState::new(cfg));
    let app = Router::new()
        .route("/health", get(health))
        .route("/metrics", get(metrics))
        .route("/v1/chat/completions", post(proxy_chat))
        .route("/v1/responses", post(proxy_responses))
        .route("/v1/messages", post(proxy_anthropic))
        .route("/v1/*path", post(proxy_other))
        .with_state(state);
    info!(%addr,"astra-gateway listening");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind listener");
    axum::serve(listener, app).await.expect("server failed");
}
fn load_config() -> Config {
    let mut cfg = env::var("ASTRA_CONFIG")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| Config {
            listen: default_listen(),
            upstreams: default_upstreams(),
            max_retries: default_retry(),
            cache_capacity: default_cache(),
            rate_per_second: default_rate(),
            rate_burst: default_burst(),
        });
    if let Ok(v) = env::var("ASTRA_LISTEN") {
        cfg.listen = v
    }
    cfg
}
async fn health() -> Json<Value> {
    Json(json!({"status":"ok"}))
}
async fn metrics(State(s): State<Arc<GatewayState>>) -> String {
    let m = s.metrics.lock().unwrap();
    format!("# TYPE astra_requests_total counter\nastra_requests_total {}\nastra_errors_total {}\nastra_cache_hits_total {}\nastra_retries_total {}\nastra_tokens_total {}\nastra_cost_usd {}\n",m.requests,m.errors,m.cache_hits,m.retries,m.tokens,m.cost_usd)
}
async fn proxy_chat(
    State(s): State<Arc<GatewayState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy(s, headers, body, "/v1/chat/completions", Protocol::OpenAi).await
}
async fn proxy_responses(
    State(s): State<Arc<GatewayState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy(s, headers, body, "/v1/responses", Protocol::Responses).await
}
async fn proxy_anthropic(
    State(s): State<Arc<GatewayState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy(s, headers, body, "/v1/messages", Protocol::Anthropic).await
}
async fn proxy_other(
    State(s): State<Arc<GatewayState>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy(s, headers, body, &format!("/v1/{path}"), Protocol::OpenAi).await
}
#[derive(Clone, Copy)]
enum Protocol {
    OpenAi,
    Anthropic,
    Responses,
}
async fn proxy(
    state: Arc<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
    path: &str,
    protocol: Protocol,
) -> Response {
    {
        let mut m = state.metrics.lock().unwrap();
        m.requests += 1;
    }
    let api_key = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .unwrap_or("anonymous")
        .to_owned();
    if !state.allowed(&api_key) {
        return response(
            StatusCode::TOO_MANY_REQUESTS,
            json!({"error":{"message":"rate limit exceeded","type":"rate_limit_error"}})
                .to_string(),
            "application/json",
        );
    }
    let original: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let is_stream = original.get("stream").and_then(Value::as_bool) == Some(true);
    let cache_key = if !is_stream {
        Some(format!("{}:{:?}", path, body.as_ref()))
    } else {
        None
    };
    if let Some(key) = &cache_key {
        if let Some((cached, content_type)) = state.cache.lock().unwrap().entries.get(key).cloned()
        {
            state.metrics.lock().unwrap().cache_hits += 1;
            return response(StatusCode::OK, cached, &content_type);
        }
    }
    let transformed = match protocol {
        Protocol::Anthropic => anthropic_to_openai(original.clone()),
        Protocol::Responses => responses_to_chat(original.clone()),
        Protocol::OpenAi => original.clone(),
    };
    let out_body = Bytes::from(serde_json::to_vec(&transformed).unwrap_or_default());
    for attempt in 0..=state.cfg.max_retries {
        let Some(upstream) = state.select_upstream(attempt) else {
            return response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":{"message":"no healthy upstream configured"}}).to_string(),
                "application/json",
            );
        };
        let upstream_path = if matches!(protocol, Protocol::Responses) {
            "/v1/chat/completions"
        } else {
            path
        };
        let url = format!(
            "{}{}",
            upstream.base_url.trim_end_matches('/'),
            upstream_path
        );
        let mut req = match http::Request::builder()
            .method(Method::POST)
            .uri(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(out_body.clone()))
        {
            Ok(r) => r,
            Err(_) => {
                return response(
                    StatusCode::BAD_GATEWAY,
                    "invalid upstream URL",
                    "text/plain",
                )
            }
        };
        if let Some(key) = upstream.api_key {
            if let Ok(value) = HeaderValue::from_str(&key) {
                if matches!(protocol, Protocol::Anthropic) {
                    req.headers_mut().insert("x-api-key", value);
                } else if let Ok(value) = HeaderValue::from_str(&format!("Bearer {key}")) {
                    req.headers_mut().insert(header::AUTHORIZATION, value);
                }
            }
        } else {
            for name in [
                header::AUTHORIZATION,
                header::HeaderName::from_static("x-api-key"),
            ] {
                if let Some(value) = headers.get(&name) {
                    req.headers_mut().insert(name, value.clone());
                }
            }
        }
        if let Some(v) = headers.get("anthropic-version") {
            req.headers_mut().insert("anthropic-version", v.clone());
        }
        let result = state.client.request(req).await;
        match result {
            Ok(resp) => {
                let status = resp.status();
                let content_type = resp
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("application/json")
                    .to_owned();
                if is_stream && status.is_success() {
                    let upstream_stream = resp.into_body().into_data_stream();
                    let stream: Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>> =
                        if matches!(protocol, Protocol::OpenAi) {
                            Box::pin(
                                upstream_stream.map(|part| {
                                    part.map_err(|e| std::io::Error::other(e.to_string()))
                                }),
                            )
                        } else {
                            Box::pin(stream::unfold(
                                (upstream_stream, Vec::<u8>::new(), false),
                                move |(mut upstream, mut pending, done)| async move {
                                    if done {
                                        return None;
                                    }
                                    loop {
                                        if let Some(index) =
                                            pending.windows(2).position(|w| w == b"\n\n")
                                        {
                                            let frame: Vec<u8> =
                                                pending.drain(..index + 2).collect();
                                            let converted = translate_sse_frame(&frame, protocol);
                                            return Some((
                                                Ok::<Bytes, std::io::Error>(Bytes::from(converted)),
                                                (upstream, pending, false),
                                            ));
                                        }
                                        match upstream.next().await {
                                            Some(Ok(bytes)) => pending.extend_from_slice(&bytes),
                                            Some(Err(e)) => {
                                                return Some((
                                                    Err(std::io::Error::other(e.to_string())),
                                                    (upstream, pending, true),
                                                ))
                                            }
                                            None => {
                                                let tail = if pending.is_empty() {
                                                    Vec::new()
                                                } else {
                                                    translate_sse_frame(&pending, protocol)
                                                };
                                                return if tail.is_empty() {
                                                    None
                                                } else {
                                                    Some((
                                                        Ok(Bytes::from(tail)),
                                                        (upstream, Vec::new(), true),
                                                    ))
                                                };
                                            }
                                        }
                                    }
                                },
                            ))
                        };
                    let mut response = Response::new(Body::from_stream(stream));
                    *response.status_mut() = status;
                    response.headers_mut().insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    response
                        .headers_mut()
                        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                    return response;
                }
                let bytes = match http_body_util::BodyExt::collect(resp.into_body()).await {
                    Ok(b) => b.to_bytes(),
                    Err(e) => {
                        error!(%e,"upstream body failed");
                        Bytes::new()
                    }
                };
                if (status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS)
                    && attempt < state.cfg.max_retries
                {
                    state.metrics.lock().unwrap().retries += 1;
                    mark_failure(&state, &upstream.name);
                    retry_delay(attempt).await;
                    continue;
                }
                {
                    let mut circuits = state.circuits.lock().unwrap();
                    let c = circuits.entry(upstream.name).or_insert(Circuit {
                        failures: 0,
                        opened: None,
                    });
                    c.failures = 0;
                    c.opened = None;
                }
                let mut result_bytes = bytes.clone();
                if status.is_success() && matches!(protocol, Protocol::Anthropic) {
                    if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                        result_bytes = Bytes::from(
                            serde_json::to_vec(&openai_to_anthropic(v)).unwrap_or_default(),
                        )
                    }
                }
                if status.is_success() && matches!(protocol, Protocol::Responses) {
                    if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                        result_bytes = Bytes::from(
                            serde_json::to_vec(&chat_to_responses(v)).unwrap_or_default(),
                        );
                    }
                }
                if status.is_success() {
                    if let Some(key) = cache_key {
                        let mut cache = state.cache.lock().unwrap();
                        cache
                            .entries
                            .insert(key.clone(), (result_bytes.clone(), content_type.clone()));
                        cache.order.push_back(key);
                        while cache.entries.len() > state.cfg.cache_capacity {
                            if let Some(old) = cache.order.pop_front() {
                                cache.entries.remove(&old);
                            }
                        }
                    }
                    update_usage(&state, &result_bytes);
                }
                return response(status, result_bytes, &content_type);
            }
            Err(e) => {
                mark_failure(&state, &upstream.name);
                if attempt >= state.cfg.max_retries {
                    error!(%e,"all upstream attempts failed");
                    state.metrics.lock().unwrap().errors += 1;
                    return response(
                        StatusCode::BAD_GATEWAY,
                        json!({"error":{"message":"upstream request failed"}}).to_string(),
                        "application/json",
                    );
                }
                state.metrics.lock().unwrap().retries += 1;
                retry_delay(attempt).await;
            }
        }
    }
    response(
        StatusCode::BAD_GATEWAY,
        "gateway exhausted retries",
        "text/plain",
    )
}
fn mark_failure(s: &GatewayState, name: &str) {
    let mut c = s.circuits.lock().unwrap();
    let state = c.entry(name.to_owned()).or_insert(Circuit {
        failures: 0,
        opened: None,
    });
    state.failures += 1;
    if state.failures >= 3 {
        state.opened = Some(Instant::now());
    }
}
async fn retry_delay(attempt: usize) {
    let base = 100u64.saturating_mul(1u64 << attempt.min(10));
    let jitter = rand::thread_rng().gen_range(0..=base / 2);
    sleep(Duration::from_millis((base + jitter).min(5000))).await;
}
fn update_usage(s: &GatewayState, b: &[u8]) {
    if let Ok(v) = serde_json::from_slice::<Value>(b) {
        let usage = &v["usage"];
        let tokens = usage["total_tokens"]
            .as_u64()
            .or_else(|| {
                usage["input_tokens"]
                    .as_u64()
                    .zip(usage["output_tokens"].as_u64())
                    .map(|(i, o)| i + o)
            })
            .unwrap_or(0);
        let mut m = s.metrics.lock().unwrap();
        m.tokens += tokens;
        m.cost_usd += tokens as f64 * 0.000002;
    }
}
fn response(status: StatusCode, body: impl Into<Body>, content_type: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(body.into())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}
fn anthropic_to_openai(mut v: Value) -> Value {
    let model = v["model"].clone();
    let mut messages = Vec::new();
    if let Some(sys) = v.get("system") {
        messages.push(json!({"role":"system","content":sys}));
    }
    if let Some(items) = v["messages"].as_array() {
        for m in items {
            messages.push(json!({"role":m["role"],"content":m["content"]}));
        }
    }
    v["model"] = model;
    let mut out = json!({"model":v["model"],"messages":messages});
    for key in [
        "max_tokens",
        "temperature",
        "top_p",
        "stream",
        "tools",
        "tool_choice",
        "stop_sequences",
    ] {
        if let Some(value) = v.get(key) {
            out[if key == "max_tokens" {
                "max_tokens"
            } else if key == "stop_sequences" {
                "stop"
            } else {
                key
            }] = value.clone();
        }
    }
    out
}
fn responses_to_chat(v: Value) -> Value {
    let input = &v["input"];
    let mut messages = Vec::new();
    if let Some(s) = input.as_str() {
        messages.push(json!({"role":"user","content":s}));
    } else if let Some(items) = input.as_array() {
        for item in items {
            let role = item["role"].as_str().unwrap_or("user");
            let content = item["content"].clone();
            messages.push(json!({"role":role,"content":content}));
        }
    }
    if let Some(instructions) = v["instructions"].as_str() {
        messages.insert(0, json!({"role":"system","content":instructions}));
    }
    let mut out = json!({"model":v["model"],"messages":messages,"stream":v["stream"]});
    for (source, target) in [
        ("max_output_tokens", "max_tokens"),
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("tools", "tools"),
        ("tool_choice", "tool_choice"),
    ] {
        if let Some(value) = v.get(source) {
            out[target] = value.clone();
        }
    }
    out
}
fn chat_to_responses(v: Value) -> Value {
    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
    let id = v["id"].as_str().unwrap_or("response");
    json!({"id":id,"object":"response","created_at":0,"status":"completed","error":null,"incomplete_details":null,"model":v["model"],"output":[{"id":format!("{id}_msg"),"type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":text,"annotations":[]}]}],"output_text":text,"usage":{"input_tokens":v["usage"]["prompt_tokens"],"output_tokens":v["usage"]["completion_tokens"],"total_tokens":v["usage"]["total_tokens"]}})
}
fn translate_sse_frame(frame: &[u8], protocol: Protocol) -> Vec<u8> {
    let text = String::from_utf8_lossy(frame);
    let Some(data) = text.lines().find_map(|line| line.strip_prefix("data:")) else {
        return frame.to_vec();
    };
    let data = data.trim();
    if data == "[DONE]" {
        return b"data: [DONE]\n\n".to_vec();
    }
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return frame.to_vec();
    };
    let translated = match protocol {
        Protocol::Anthropic => {
            let delta = value["choices"][0]["delta"]["content"]
                .as_str()
                .unwrap_or("");
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":delta}})
        }
        Protocol::Responses => {
            let delta = value["choices"][0]["delta"]["content"]
                .as_str()
                .unwrap_or("");
            json!({"type":"response.output_text.delta","delta":delta,"output_index":0,"content_index":0})
        }
        Protocol::OpenAi => value,
    };
    format!("data: {}\n\n", translated).into_bytes()
}
fn openai_to_anthropic(v: Value) -> Value {
    let content = v["choices"][0]["message"]["content"].clone();
    let text = content.as_str().unwrap_or("");
    let usage = &v["usage"];
    json!({"id":v["id"],"type":"message","role":"assistant","content":[{"type":"text","text":text}],"model":v["model"],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":usage["prompt_tokens"],"output_tokens":usage["completion_tokens"]}})
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    #[test]
    fn translates_anthropic_messages_and_usage() {
        let input = json!({"model":"m","system":"rules","messages":[{"role":"user","content":"hello"}],"max_tokens":12,"stop_sequences":["x"]});
        let out = anthropic_to_openai(input);
        assert_eq!(out["messages"][0]["role"], "system");
        assert_eq!(out["messages"][1]["content"], "hello");
        assert_eq!(out["stop"], json!(["x"]));
    }
    #[test]
    fn translates_openai_completion_to_anthropic_shape() {
        let out = openai_to_anthropic(
            json!({"id":"x","model":"m","choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":2,"completion_tokens":3}}),
        );
        assert_eq!(out["content"][0]["text"], "ok");
        assert_eq!(out["usage"]["input_tokens"], 2);
    }
    #[test]
    fn translates_responses_request_and_result() {
        let request = responses_to_chat(
            json!({"model":"m","instructions":"rules","input":"hello","max_output_tokens":9}),
        );
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["messages"][1]["content"], "hello");
        assert_eq!(request["max_tokens"], 9);
        let result = chat_to_responses(
            json!({"id":"x","model":"m","choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":2,"completion_tokens":3,"total_tokens":5}}),
        );
        assert_eq!(result["output_text"], "ok");
        assert_eq!(result["usage"]["total_tokens"], 5);
    }
}
