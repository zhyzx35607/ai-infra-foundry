use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, Method, Request, Response, StatusCode},
    routing::any,
    Router,
};
use etag_range_cache::{CacheConfig, RangeCache};
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

#[derive(Clone)]
struct Source {
    etag: String,
    bytes: Vec<u8>,
}

struct Origin {
    source: RwLock<Source>,
    range_requests: AtomicUsize,
    ignore_ranges: AtomicBool,
    response_delay: Duration,
}

impl Origin {
    fn new(bytes: Vec<u8>, response_delay: Duration) -> Self {
        Self {
            source: RwLock::new(Source {
                etag: "\"v1\"".to_owned(),
                bytes,
            }),
            range_requests: AtomicUsize::new(0),
            ignore_ranges: AtomicBool::new(false),
            response_delay,
        }
    }

    fn replace(&self, etag: &str, bytes: Vec<u8>) {
        *self.source.write().expect("source lock poisoned") = Source {
            etag: etag.to_owned(),
            bytes,
        };
    }
}

async fn handle(State(origin): State<Arc<Origin>>, request: Request<Body>) -> Response<Body> {
    let source = origin.source.read().expect("source lock poisoned").clone();
    let mut response = Response::builder();
    response = response.header(header::ETAG, source.etag.as_str());

    if request.method() == Method::HEAD {
        return response
            .header(header::CONTENT_LENGTH, source.bytes.len().to_string())
            .body(Body::empty())
            .expect("valid HEAD response");
    }

    if request.method() != Method::GET {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .body(Body::empty())
            .expect("valid method response");
    }

    origin.range_requests.fetch_add(1, Ordering::SeqCst);
    if !origin.response_delay.is_zero() {
        tokio::time::sleep(origin.response_delay).await;
    }

    let headers = request.headers();
    if headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        != Some(source.etag.as_str())
    {
        return response
            .status(StatusCode::PRECONDITION_FAILED)
            .body(Body::empty())
            .expect("valid precondition response");
    }

    if origin.ignore_ranges.load(Ordering::SeqCst) {
        return response
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, source.bytes.len().to_string())
            .body(Body::from(source.bytes))
            .expect("valid ignored-range response");
    }

    let Some((start, end)) = parse_range(headers) else {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .body(Body::empty())
            .expect("valid range error response");
    };
    if start >= end || end > source.bytes.len() as u64 {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .body(Body::empty())
            .expect("valid range error response");
    }

    let body = source.bytes[start as usize..end as usize].to_vec();
    response
        .status(StatusCode::PARTIAL_CONTENT)
        .header(
            header::CONTENT_RANGE,
            format!("bytes {}-{}/{}", start, end - 1, source.bytes.len()),
        )
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .body(Body::from(body))
        .expect("valid range response")
}

fn parse_range(headers: &HeaderMap) -> Option<(u64, u64)> {
    let range = headers
        .get(header::RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes=")?;
    let (start, last) = range.split_once('-')?;
    Some((
        start.parse().ok()?,
        last.parse::<u64>().ok()?.checked_add(1)?,
    ))
}

struct RunningOrigin {
    origin: Arc<Origin>,
    url: String,
    task: JoinHandle<()>,
}

async fn spawn_origin(bytes: Vec<u8>, response_delay: Duration) -> RunningOrigin {
    let origin = Arc::new(Origin::new(bytes, response_delay));
    let app = Router::new()
        .route("/object", any(handle))
        .with_state(origin.clone());
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local origin");
    let address: SocketAddr = listener.local_addr().expect("local address");
    let url = format!("http://{address}/object");
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve local origin");
    });
    RunningOrigin { origin, url, task }
}

impl Drop for RunningOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn config() -> CacheConfig {
    CacheConfig {
        block_size: 64,
        max_cache_bytes: 1024,
        max_request_bytes: 512,
        max_concurrent_fetches: 4,
        coalesce_delay: Duration::from_millis(35),
    }
}

fn source_bytes(salt: u8) -> Vec<u8> {
    (0..512)
        .map(|index| (index as u8).wrapping_add(salt))
        .collect()
}

#[tokio::test]
async fn overlapping_reads_share_adjacent_range_fetches() {
    let source = source_bytes(7);
    let origin = spawn_origin(source.clone(), Duration::ZERO).await;
    let cache = RangeCache::new(config()).expect("valid cache config");

    let (left, right) = tokio::join!(
        cache.get(&origin.url, 0..100),
        cache.get(&origin.url, 50..150),
    );
    let left = left.expect("first range succeeds");
    let right = right.expect("overlapping range succeeds");

    assert_eq!(left.bytes.as_ref(), &source[0..100]);
    assert_eq!(right.bytes.as_ref(), &source[50..150]);
    assert_eq!(left.etag, "\"v1\"");
    assert_eq!(right.etag, "\"v1\"");
    assert_eq!(origin.origin.range_requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn canceling_the_first_waiter_does_not_cancel_a_shared_fetch() {
    let source = source_bytes(19);
    let origin = spawn_origin(source.clone(), Duration::from_millis(100)).await;
    let cache = RangeCache::new(config()).expect("valid cache config");

    let first_cache = cache.clone();
    let first_url = origin.url.clone();
    let first = tokio::spawn(async move { first_cache.get(&first_url, 0..128).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while origin.origin.range_requests.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("shared fetch started");
    first.abort();

    let result = cache
        .get(&origin.url, 32..96)
        .await
        .expect("remaining waiter receives the fetch result");
    assert_eq!(result.bytes.as_ref(), &source[32..96]);
    assert_eq!(origin.origin.range_requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn replacement_invalidates_cached_bytes_and_keeps_etags_consistent() {
    let old_source = source_bytes(3);
    let new_source = source_bytes(91);
    let origin = spawn_origin(old_source, Duration::ZERO).await;
    let cache = RangeCache::new(config()).expect("valid cache config");

    let old = cache
        .get(&origin.url, 16..96)
        .await
        .expect("initial version succeeds");
    assert_eq!(old.etag, "\"v1\"");

    origin.origin.replace("\"v2\"", new_source.clone());
    let current = cache
        .get(&origin.url, 16..96)
        .await
        .expect("replacement version succeeds");

    assert_eq!(current.etag, "\"v2\"");
    assert_eq!(current.bytes.as_ref(), &new_source[16..96]);
    assert_ne!(current.bytes.as_ref(), &old.bytes[..]);
}

#[tokio::test]
async fn ignored_range_response_fails_closed() {
    let origin = spawn_origin(source_bytes(4), Duration::ZERO).await;
    origin.origin.ignore_ranges.store(true, Ordering::SeqCst);
    let cache = RangeCache::new(config()).expect("valid cache config");

    assert!(cache.get(&origin.url, 8..32).await.is_err());
}
