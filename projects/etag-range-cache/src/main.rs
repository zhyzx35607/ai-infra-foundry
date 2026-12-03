use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_MATCH, RANGE};
use axum::http::{HeaderMap, Method, Response, StatusCode};
use axum::routing::any;
use axum::Router;
use etag_range_cache::{CacheConfig, CacheError, RangeCache};
use std::collections::HashMap;
use std::env;
use std::net::SocketAddr;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const OBJECT_BYTES: usize = 1024 * 1024;
const HOT_WINDOW_BYTES: usize = 256 * 1024;
const BLOCK_BYTES: usize = 64 * 1024;

#[derive(Clone)]
struct Version {
    etag: String,
    bytes: Arc<[u8]>,
}

#[derive(Default)]
struct Counters {
    range_requests: AtomicUsize,
}

#[derive(Clone)]
struct OriginState {
    current: Arc<RwLock<Version>>,
    counters: Arc<Counters>,
}

impl OriginState {
    async fn replace(&self, version: Version) {
        *self.current.write().await = version;
    }

    fn range_requests(&self) -> usize {
        self.counters.range_requests.load(Ordering::Relaxed)
    }
}

async fn scripted_origin(
    Path(mode): Path<String>,
    State(state): State<OriginState>,
    method: Method,
    headers: HeaderMap,
) -> Response<Body> {
    let version = state.current.read().await.clone();
    if method == Method::HEAD {
        return response(
            StatusCode::OK,
            &version.etag,
            version.bytes.len(),
            None,
            Body::empty(),
        );
    }
    if method != Method::GET {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .body(Body::empty())
            .expect("static response is valid");
    }

    state
        .counters
        .range_requests
        .fetch_add(1, Ordering::Relaxed);
    // Keeping the origin fetch open makes cancellation and version replacement race with
    // real in-flight work instead of only exercising completed cache entries.
    sleep(Duration::from_millis(8)).await;

    let supplied_etag = headers
        .get(IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if supplied_etag != version.etag {
        return Response::builder()
            .status(StatusCode::PRECONDITION_FAILED)
            .header(ETAG, version.etag)
            .body(Body::empty())
            .expect("static response is valid");
    }

    if mode == "ignore" {
        return response(
            StatusCode::OK,
            &version.etag,
            version.bytes.len(),
            None,
            Body::from(version.bytes.as_ref().to_vec()),
        );
    }

    let Some(range) = headers
        .get(RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_range)
    else {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::empty())
            .expect("static response is valid");
    };
    if range.start >= range.end || range.end > version.bytes.len() {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(CONTENT_RANGE, format!("bytes */{}", version.bytes.len()))
            .body(Body::empty())
            .expect("static response is valid");
    }

    let complete = &version.bytes[range.clone()];
    let body = if mode == "truncate" {
        Body::from(complete[..complete.len().saturating_sub(1)].to_vec())
    } else {
        Body::from(complete.to_vec())
    };
    response(
        StatusCode::PARTIAL_CONTENT,
        &version.etag,
        complete.len(),
        Some(format!(
            "bytes {}-{}/{}",
            range.start,
            range.end - 1,
            version.bytes.len()
        )),
        body,
    )
}

fn response(
    status: StatusCode,
    etag: &str,
    content_length: usize,
    content_range: Option<String>,
    body: Body,
) -> Response<Body> {
    let mut builder = Response::builder()
        .status(status)
        .header(ETAG, etag)
        .header(CONTENT_LENGTH, content_length.to_string());
    if let Some(content_range) = content_range {
        builder = builder.header(CONTENT_RANGE, content_range);
    }
    builder
        .body(body)
        .expect("scripted response headers are valid")
}

fn parse_range(value: &str) -> Option<Range<usize>> {
    let spec = value.strip_prefix("bytes=")?;
    let (start, inclusive_end) = spec.split_once('-')?;
    if inclusive_end.contains('-') {
        return None;
    }
    let start = start.parse().ok()?;
    let inclusive_end: usize = inclusive_end.parse().ok()?;
    Some(start..inclusive_end.checked_add(1)?)
}

async fn start_origin(state: OriginState) -> Result<(SocketAddr, JoinHandle<()>), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| format!("bind local origin: {error}"))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("read local origin address: {error}"))?;
    let app = Router::new()
        .route("/:mode", any(scripted_origin))
        .with_state(state);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((address, server))
}

fn make_version(seed: u64, number: u8) -> Version {
    let mut bytes = Vec::with_capacity(OBJECT_BYTES);
    for index in 0..OBJECT_BYTES {
        let mixed = seed
            .wrapping_add((index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .rotate_left((index % 63) as u32);
        bytes.push((mixed as u8).wrapping_add(number.wrapping_mul(83)));
    }
    Version {
        etag: format!("\"scripted-v{number}\""),
        bytes: bytes.into(),
    }
}

fn mix(mut value: u64) -> u64 {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn request_range(seed: u64, index: usize) -> Range<u64> {
    let random = mix(seed ^ index as u64);
    let max_start = HOT_WINDOW_BYTES - 8192;
    let start = (random as usize % max_start) as u64;
    let length = 1024 + ((random >> 32) as usize % 7169);
    start..start + length as u64
}

async fn verify_result(
    cache: &RangeCache,
    url: &str,
    range: Range<u64>,
    sources: &HashMap<String, Arc<[u8]>>,
) -> Result<(), String> {
    let mut retries = 0;
    loop {
        match cache.get(url, range.clone()).await {
            Ok(result) => {
                let source = sources
                    .get(&result.etag)
                    .ok_or_else(|| format!("origin returned unknown ETag {}", result.etag))?;
                let expected = &source[range.start as usize..range.end as usize];
                if result.bytes.as_ref() != expected {
                    return Err(format!("bytes did not match source for {}", result.etag));
                }
                return Ok(());
            }
            Err(CacheError::VersionChanged) if retries < 5 => {
                retries += 1;
            }
            Err(error) => return Err(format!("cache read failed: {error}")),
        }
    }
}

async fn run_workload_phase(
    cache: RangeCache,
    url: String,
    seed: u64,
    request_indexes: Range<usize>,
    readers: usize,
    sources: Arc<HashMap<String, Arc<[u8]>>>,
) -> Result<(), String> {
    let next_request = Arc::new(AtomicUsize::new(request_indexes.start));
    let failure = Arc::new(Mutex::new(None::<String>));
    let mut tasks = Vec::with_capacity(readers);
    for _ in 0..readers {
        let cache = cache.clone();
        let url = url.clone();
        let sources = sources.clone();
        let next_request = next_request.clone();
        let failure = failure.clone();
        let end = request_indexes.end;
        tasks.push(tokio::spawn(async move {
            loop {
                let index = next_request.fetch_add(1, Ordering::Relaxed);
                if index >= end {
                    return;
                }
                let range = request_range(seed, index);
                if let Err(error) = verify_result(&cache, &url, range, &sources).await {
                    *failure.lock().await = Some(error);
                    return;
                }
            }
        }));
    }
    for task in tasks {
        task.await
            .map_err(|error| format!("reader task failed: {error}"))?;
    }
    if let Some(error) = failure.lock().await.take() {
        return Err(error);
    }
    Ok(())
}

async fn verify_overlap_coalescing(
    cache: &RangeCache,
    state: &OriginState,
    url: &str,
    sources: Arc<HashMap<String, Arc<[u8]>>>,
    readers: usize,
) -> Result<usize, String> {
    let range = 768 * 1024..768 * 1024 + 8192;
    let before = state.range_requests();
    let mut tasks = Vec::with_capacity(readers);
    for _ in 0..readers {
        let cache = cache.clone();
        let url = url.to_owned();
        let sources = sources.clone();
        let range = range.clone();
        tasks.push(tokio::spawn(async move {
            verify_result(&cache, &url, range, &sources).await
        }));
    }
    for task in tasks {
        task.await
            .map_err(|error| format!("overlap task failed: {error}"))??;
    }
    let fetches = state.range_requests() - before;
    if fetches != 1 {
        return Err(format!(
            "overlapping-read check used {fetches} origin range requests, expected one"
        ));
    }
    Ok(fetches)
}

async fn exercise_cancellation(
    cache: &RangeCache,
    state: &OriginState,
    url: &str,
    sources: &HashMap<String, Arc<[u8]>>,
) -> Result<(), String> {
    let range = 512 * 1024..512 * 1024 + 4096;
    let before = state.range_requests();
    let owner_cache = cache.clone();
    let owner_url = url.to_owned();
    let owner_range = range.clone();
    let owner = tokio::spawn(async move { owner_cache.get(&owner_url, owner_range).await });

    timeout(Duration::from_secs(2), async {
        while state.range_requests() == before {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .map_err(|_| "cancel scenario never reached an origin fetch".to_owned())?;
    owner.abort();
    let _ = owner.await;

    verify_result(cache, url, range, sources).await?;
    Ok(())
}

async fn expect_failure(cache: &RangeCache, url: &str) -> Result<(), String> {
    match cache.get(url, 32..4096).await {
        Ok(_) => Err(format!("malformed origin response from {url} was accepted")),
        Err(_) => Ok(()),
    }
}

async fn selfcheck(seed: u64, readers: usize, requests: usize) -> Result<(), String> {
    let first = make_version(seed, 0);
    let second = make_version(seed, 1);
    let mut source_map = HashMap::new();
    source_map.insert(first.etag.clone(), first.bytes.clone());
    source_map.insert(second.etag.clone(), second.bytes.clone());
    let sources = Arc::new(source_map);
    let state = OriginState {
        current: Arc::new(RwLock::new(first.clone())),
        counters: Arc::new(Counters::default()),
    };
    let (address, server) = start_origin(state.clone()).await?;
    let base_url = format!("http://{address}");
    let cache = RangeCache::new(CacheConfig {
        block_size: BLOCK_BYTES,
        max_cache_bytes: 8 * BLOCK_BYTES,
        max_request_bytes: 16 * BLOCK_BYTES,
        max_concurrent_fetches: 8,
        coalesce_delay: Duration::from_millis(20),
    })
    .map_err(|error| format!("create cache: {error}"))?;

    let object_url = format!("{base_url}/object");
    let midpoint = requests.div_ceil(2);
    run_workload_phase(
        cache.clone(),
        object_url.clone(),
        seed,
        0..midpoint,
        readers,
        sources.clone(),
    )
    .await?;
    state.replace(second).await;
    run_workload_phase(
        cache.clone(),
        object_url.clone(),
        seed,
        midpoint..requests,
        readers,
        sources.clone(),
    )
    .await?;

    let overlap_readers = readers.max(2);
    verify_overlap_coalescing(
        &cache,
        &state,
        &object_url,
        sources.clone(),
        overlap_readers,
    )
    .await?;

    let workload_range_requests = state.range_requests();
    let uncached_baseline = requests + overlap_readers;
    if workload_range_requests >= uncached_baseline {
        server.abort();
        return Err(format!(
            "overlapping workload did not reduce origin range requests ({workload_range_requests} for {uncached_baseline} reads)"
        ));
    }

    exercise_cancellation(&cache, &state, &object_url, &sources).await?;
    expect_failure(&cache, &format!("{base_url}/truncate")).await?;
    expect_failure(&cache, &format!("{base_url}/ignore")).await?;

    server.abort();
    println!(
        "selfcheck ok: seed={seed} readers={readers} reads={requests} origin_range_requests={workload_range_requests} uncached_baseline={uncached_baseline} overlap_cohort={overlap_readers} cancellation=ok truncated=blocked ignored_range=blocked version_replacement=verified"
    );
    Ok(())
}

fn parse_args() -> Result<(u64, usize, usize), String> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if command != "selfcheck" {
        return Err(usage());
    }

    let mut seed = 731u64;
    let mut readers = 32usize;
    let mut requests = 1000usize;
    let mut seen = HashMap::new();
    while let Some(option) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}\n{}", usage()))?;
        if seen.insert(option.clone(), ()).is_some() {
            return Err(format!("duplicate option {option}\n{}", usage()));
        }
        match option.as_str() {
            "--seed" => {
                seed = value
                    .parse()
                    .map_err(|_| "--seed must be a u64".to_owned())?
            }
            "--readers" => {
                readers = value
                    .parse()
                    .map_err(|_| "--readers must be a positive integer".to_owned())?
            }
            "--requests" => {
                requests = value
                    .parse()
                    .map_err(|_| "--requests must be a positive integer".to_owned())?
            }
            _ => return Err(format!("unknown option {option}\n{}", usage())),
        }
    }
    if readers == 0 || readers > 1024 {
        return Err("--readers must be in 1..=1024".to_owned());
    }
    if requests < 2 || requests > 1_000_000 {
        return Err("--requests must be in 2..=1000000".to_owned());
    }
    Ok((seed, readers, requests))
}

fn usage() -> String {
    "usage: etag-range-cache selfcheck [--seed N] [--readers N] [--requests N]".to_owned()
}

#[tokio::main]
async fn main() {
    match parse_args() {
        Ok((seed, readers, requests)) => {
            if let Err(error) = selfcheck(seed, readers, requests).await {
                eprintln!("error: {error}");
                std::process::exit(2);
            }
        }
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
    }
}
