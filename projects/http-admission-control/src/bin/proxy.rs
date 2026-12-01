use std::{
    env,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use http_admission_control::{AdmissionController, AdmissionError, Config};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn respond(
    mut stream: TcpStream,
    admission: Arc<AdmissionController>,
    backend_delay: Duration,
) {
    let mut request = [0_u8; 1024];
    let length = match stream.read(&mut request).await {
        Ok(length) => length,
        Err(_) => return,
    };
    let first_line = String::from_utf8_lossy(&request[..length]);
    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
    if path == "/metrics" {
        let metrics = admission.metrics();
        let body = format!("{{\"in_flight\":{},\"limit\":{},\"admitted\":{},\"queued\":{},\"rejected\":{},\"expired\":{},\"max_in_flight\":{},\"latency_total_micros\":{},\"latency_samples\":{}}}", metrics.in_flight, metrics.limit, metrics.admitted, metrics.queued, metrics.rejected, metrics.expired, metrics.max_in_flight, metrics.latency_total_micros, metrics.latency_samples);
        write_response(&mut stream, "200 OK", &body).await;
        return;
    }
    let queued_at = Instant::now();
    let permit = match admission.acquire().await {
        Ok(permit) => permit,
        Err(AdmissionError::QueueFull) => {
            write_response(&mut stream, "503 Service Unavailable", "overloaded").await;
            return;
        }
        Err(AdmissionError::DeadlineExceeded) => {
            write_response(&mut stream, "504 Gateway Timeout", "queue deadline expired").await;
            return;
        }
    };
    let queue_duration = queued_at.elapsed();
    let started = Instant::now();
    tokio::time::sleep(backend_delay).await;
    let latency = started.elapsed();
    admission.record_latency(latency, false);
    drop(permit);
    let body = format!(
        "ok queue_ms={} latency_ms={}",
        queue_duration.as_millis(),
        latency.as_millis()
    );
    write_response(&mut stream, "200 OK", &body).await;
}

async fn write_response(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = stream.write_all(response.as_bytes()).await;
}

#[tokio::main]
async fn main() {
    let address = env::var("LISTEN_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let backend_delay = env::var("BACKEND_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(50);
    let admission = Arc::new(AdmissionController::new(Config::default()));
    let address: SocketAddr = address
        .parse()
        .expect("LISTEN_ADDR must be a socket address");
    let listener = TcpListener::bind(address)
        .await
        .expect("failed to bind listener");
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .expect("failed to accept connection");
        let admission = Arc::clone(&admission);
        tokio::spawn(respond(
            stream,
            admission,
            Duration::from_millis(backend_delay),
        ));
    }
}
