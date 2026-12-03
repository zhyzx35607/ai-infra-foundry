use crate::codec::{DecodeLimits, RespDecoder, RespValue};
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::time::{timeout_at, Instant};

#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub max_outbound: usize,
    pub max_pushes: usize,
    pub request_timeout: Duration,
    pub decode_limits: DecodeLimits,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            max_outbound: 128,
            max_pushes: 128,
            request_timeout: Duration::from_secs(5),
            decode_limits: DecodeLimits::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    Timeout,
    Encode(String),
    Connection(String),
    Closed,
    Configuration(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => formatter.write_str("request deadline elapsed"),
            Self::Encode(message) => write!(formatter, "command encoding failed: {message}"),
            Self::Connection(message) => write!(formatter, "connection failed: {message}"),
            Self::Closed => formatter.write_str("connection is closed"),
            Self::Configuration(message) => {
                write!(formatter, "invalid client configuration: {message}")
            }
        }
    }
}

impl std::error::Error for ClientError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientStats {
    /// Peak number of admitted requests awaiting a wire reply.
    pub max_outbound_observed: usize,
    /// Peak number of pushes waiting in the bounded delivery channel.
    pub max_pushes_observed: usize,
    /// Number of pushes discarded because the bounded delivery queue was full or closed.
    pub dropped_pushes: u64,
    /// Number of non-push replies consumed, including replies for canceled requests.
    pub replies_consumed: u64,
    /// Admitted requests still awaiting a wire reply.
    pub current_outbound: usize,
}

#[derive(Default)]
struct AtomicStats {
    max_outbound_observed: AtomicUsize,
    max_pushes_observed: AtomicUsize,
    dropped_pushes: AtomicU64,
    replies_consumed: AtomicU64,
}

impl AtomicStats {
    fn observe_peak(peak: &AtomicUsize, queued: usize) {
        let mut observed = peak.load(Ordering::Relaxed);
        while queued > observed {
            match peak.compare_exchange_weak(observed, queued, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(actual) => observed = actual,
            }
        }
    }

    fn observe_outbound(&self, queued: usize) {
        Self::observe_peak(&self.max_outbound_observed, queued);
    }

    fn observe_pushes(&self, queued: usize) {
        Self::observe_peak(&self.max_pushes_observed, queued);
    }
}

struct Command {
    frame: Vec<u8>,
    reply: oneshot::Sender<Result<RespValue, ClientError>>,
    admission: OwnedSemaphorePermit,
}

struct PendingReply {
    reply: oneshot::Sender<Result<RespValue, ClientError>>,
    _admission: OwnedSemaphorePermit,
}

#[derive(Clone)]
pub struct Client {
    outbound: mpsc::Sender<Command>,
    admission: Arc<Semaphore>,
    max_outbound: usize,
    terminal_error: Arc<Mutex<Option<ClientError>>>,
    stats: Arc<AtomicStats>,
    request_timeout: Duration,
    max_frame_bytes: usize,
    max_bulk_bytes: usize,
    max_elements: usize,
}

pub struct PushReceiver {
    receiver: mpsc::Receiver<RespValue>,
    capacity: usize,
}

impl PushReceiver {
    pub async fn recv(&mut self) -> Option<RespValue> {
        self.receiver.recv().await
    }

    pub fn max_capacity(&self) -> usize {
        self.capacity
    }
}

impl Client {
    pub async fn connect<A: ToSocketAddrs>(
        addr: A,
        config: ClientConfig,
    ) -> Result<(Self, PushReceiver), ClientError> {
        if config.max_outbound == 0 || config.max_pushes == 0 {
            return Err(ClientError::Configuration(
                "max_outbound and max_pushes must be nonzero".to_owned(),
            ));
        }
        if config.request_timeout.is_zero() {
            return Err(ClientError::Configuration(
                "request_timeout must be nonzero".to_owned(),
            ));
        }
        if config.decode_limits.max_frame_bytes == 0 {
            return Err(ClientError::Configuration(
                "max_frame_bytes must be nonzero".to_owned(),
            ));
        }

        let stream = TcpStream::connect(addr)
            .await
            .map_err(|error| ClientError::Connection(error.to_string()))?;
        let (outbound, outbound_receiver) = mpsc::channel(config.max_outbound);
        let admission = Arc::new(Semaphore::new(config.max_outbound));
        let (push_sender, push_receiver) = mpsc::channel(config.max_pushes);
        let terminal_error = Arc::new(Mutex::new(None));
        let stats = Arc::new(AtomicStats::default());
        let driver_terminal = Arc::clone(&terminal_error);
        let driver_stats = Arc::clone(&stats);
        let decode_limits = config.decode_limits.clone();

        tokio::spawn(async move {
            run_connection(
                stream,
                outbound_receiver,
                push_sender,
                decode_limits,
                driver_terminal,
                driver_stats,
            )
            .await;
        });

        Ok((
            Self {
                outbound,
                admission,
                max_outbound: config.max_outbound,
                terminal_error,
                stats,
                request_timeout: config.request_timeout,
                max_frame_bytes: config.decode_limits.max_frame_bytes,
                max_bulk_bytes: config.decode_limits.max_bulk_bytes,
                max_elements: config.decode_limits.max_elements,
            },
            PushReceiver {
                receiver: push_receiver,
                capacity: config.max_pushes,
            },
        ))
    }

    pub async fn execute(&self, args: Vec<Vec<u8>>) -> Result<RespValue, ClientError> {
        let deadline = Instant::now() + self.request_timeout;
        let (reply, receiver) = oneshot::channel();
        let outbound_limit = self.max_outbound;
        let max_frame_bytes = self.max_frame_bytes;
        let max_bulk_bytes = self.max_bulk_bytes;
        let max_elements = self.max_elements;
        let admission = Arc::clone(&self.admission);
        let outbound = self.outbound.clone();
        let terminal_error = Arc::clone(&self.terminal_error);
        let stats = Arc::clone(&self.stats);

        match timeout_at(deadline, async move {
            let request_admission = Arc::clone(&admission)
                .acquire_owned()
                .await
                .map_err(|_| ClientError::Closed)?;
            let outstanding = outbound_limit.saturating_sub(admission.available_permits());
            stats.observe_outbound(outstanding);
            let frame = encode_command(&args, max_frame_bytes, max_bulk_bytes, max_elements)?;
            let command = Command {
                frame,
                reply,
                admission: request_admission,
            };
            let permit = outbound.reserve().await.map_err(|_| {
                terminal_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .unwrap_or(ClientError::Closed)
            })?;
            permit.send(command);
            receiver.await.map_err(|_| {
                terminal_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .unwrap_or(ClientError::Closed)
            })?
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(ClientError::Timeout),
        }
    }

    pub fn stats(&self) -> ClientStats {
        ClientStats {
            max_outbound_observed: self.stats.max_outbound_observed.load(Ordering::Relaxed),
            max_pushes_observed: self.stats.max_pushes_observed.load(Ordering::Relaxed),
            dropped_pushes: self.stats.dropped_pushes.load(Ordering::Relaxed),
            replies_consumed: self.stats.replies_consumed.load(Ordering::Relaxed),
            current_outbound: self
                .max_outbound
                .saturating_sub(self.admission.available_permits()),
        }
    }
}

fn encode_command(
    args: &[Vec<u8>],
    max_frame_bytes: usize,
    max_bulk_bytes: usize,
    max_elements: usize,
) -> Result<Vec<u8>, ClientError> {
    if args.is_empty() {
        return Err(ClientError::Encode(
            "a command must contain at least one argument".to_owned(),
        ));
    }
    if args.len() > max_elements {
        return Err(ClientError::Encode(format!(
            "command has {} arguments, limit is {max_elements}",
            args.len()
        )));
    }

    let mut frame_len = 1usize
        .checked_add(args.len().to_string().len())
        .and_then(|length| length.checked_add(2))
        .ok_or_else(|| ClientError::Encode("command frame size overflow".to_owned()))?;
    for arg in args {
        if arg.len() > max_bulk_bytes {
            return Err(ClientError::Encode(format!(
                "argument has {} bytes, limit is {max_bulk_bytes}",
                arg.len()
            )));
        }
        frame_len = frame_len
            .checked_add(1 + arg.len().to_string().len() + 2)
            .and_then(|length| length.checked_add(arg.len()))
            .and_then(|length| length.checked_add(2))
            .ok_or_else(|| ClientError::Encode("command frame size overflow".to_owned()))?;
        if frame_len > max_frame_bytes {
            return Err(ClientError::Encode(format!(
                "command frame exceeds {max_frame_bytes} bytes"
            )));
        }
    }

    let mut frame = Vec::with_capacity(frame_len);
    frame.push(b'*');
    frame.extend_from_slice(args.len().to_string().as_bytes());
    frame.extend_from_slice(b"\r\n");
    for arg in args {
        frame.push(b'$');
        frame.extend_from_slice(arg.len().to_string().as_bytes());
        frame.extend_from_slice(b"\r\n");
        frame.extend_from_slice(arg);
        frame.extend_from_slice(b"\r\n");
    }
    Ok(frame)
}

async fn run_connection(
    stream: TcpStream,
    mut outbound: mpsc::Receiver<Command>,
    pushes: mpsc::Sender<RespValue>,
    decode_limits: DecodeLimits,
    terminal_error: Arc<Mutex<Option<ClientError>>>,
    stats: Arc<AtomicStats>,
) {
    let (mut reader, mut writer) = stream.into_split();
    let max_frame_bytes = decode_limits.max_frame_bytes;
    let mut decoder = RespDecoder::new(decode_limits);
    let mut pending = VecDeque::<PendingReply>::new();
    let mut read_buffer = [0u8; 8192];

    let terminal = loop {
        tokio::select! {
            command = outbound.recv() => {
                let Some(command) = command else {
                    break ClientError::Closed;
                };

                // A partial write is ambiguous. The connection is closed on failure and
                // this command is never replayed on a replacement connection.
                pending.push_back(PendingReply {
                    reply: command.reply,
                    _admission: command.admission,
                });
                if let Err(error) = writer.write_all(&command.frame).await {
                    break ClientError::Connection(error.to_string());
                }
            }
            read_result = reader.read(&mut read_buffer) => {
                match read_result {
                    Ok(0) => break ClientError::Connection("peer closed the socket".to_owned()),
                    Ok(bytes_read) => {
                        if let Err(message) = process_read_bytes(
                            &read_buffer[..bytes_read],
                            max_frame_bytes,
                            &mut decoder,
                            &mut pending,
                            &pushes,
                            &stats,
                        ) {
                            break ClientError::Connection(message);
                        }
                    }
                    Err(error) => break ClientError::Connection(error.to_string()),
                }
            }
        }
    };

    {
        let mut stored = terminal_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if stored.is_none() {
            *stored = Some(terminal.clone());
        }
    }

    outbound.close();
    while let Some(reply) = pending.pop_front() {
        let _ = reply.reply.send(Err(terminal.clone()));
    }
    while let Ok(command) = outbound.try_recv() {
        let _ = command.reply.send(Err(terminal.clone()));
    }
}

fn process_read_bytes(
    bytes: &[u8],
    max_frame_bytes: usize,
    decoder: &mut RespDecoder,
    pending: &mut VecDeque<PendingReply>,
    pushes: &mpsc::Sender<RespValue>,
    stats: &AtomicStats,
) -> Result<(), String> {
    let mut offset = 0;
    while offset < bytes.len() {
        let available = max_frame_bytes.saturating_sub(decoder.buffered_len());
        let chunk_len = available.max(1).min(bytes.len() - offset);
        decoder
            .feed(&bytes[offset..offset + chunk_len])
            .map_err(|error| error.to_string())?;
        offset += chunk_len;

        while let Some(value) = decoder.decode().map_err(|error| error.to_string())? {
            if is_push(&value) {
                match pushes.try_reserve() {
                    Ok(permit) => {
                        let queued = pushes.max_capacity().saturating_sub(pushes.capacity());
                        stats.observe_pushes(queued);
                        permit.send(value);
                    }
                    Err(_) => {
                        stats.dropped_pushes.fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else if let Some(reply) = pending.pop_front() {
                stats.replies_consumed.fetch_add(1, Ordering::Relaxed);
                let _ = reply.reply.send(Ok(value));
            } else {
                return Err("received a command reply with no pending request".to_owned());
            }
        }
    }
    Ok(())
}

fn is_push(value: &RespValue) -> bool {
    match value {
        RespValue::Push(_) => true,
        RespValue::Attribute { value, .. } => is_push(value),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{Client, ClientConfig, ClientError};
    use crate::codec::RespValue;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;

    async fn read_ping(stream: &mut TcpStream) -> std::io::Result<()> {
        let mut frame = [0; 14];
        stream.read_exact(&mut frame).await?;
        assert_eq!(&frame, b"*1\r\n$4\r\nPING\r\n");
        Ok(())
    }

    #[tokio::test]
    async fn timed_out_request_keeps_its_fifo_slot_until_its_reply_arrives() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (first_seen_sender, first_seen_receiver) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_ping(&mut stream).await.unwrap();
            first_seen_sender.send(()).unwrap();
            read_ping(&mut stream).await.unwrap();
            stream.write_all(b"+older\r\n+newer\r\n").await.unwrap();
        });

        let config = ClientConfig {
            max_outbound: 2,
            request_timeout: Duration::from_millis(40),
            ..ClientConfig::default()
        };
        let (client, _pushes) = Client::connect(address, config).await.unwrap();
        let first_client = client.clone();
        let first = tokio::spawn(async move { first_client.execute(vec![b"PING".to_vec()]).await });
        first_seen_receiver.await.unwrap();
        assert_eq!(first.await.unwrap(), Err(ClientError::Timeout));

        let second = client.execute(vec![b"PING".to_vec()]).await.unwrap();
        assert_eq!(second, RespValue::SimpleString("newer".to_owned()));
        assert_eq!(client.stats().replies_consumed, 2);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn terminal_socket_error_fans_out_to_all_pending_calls() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_ping(&mut stream).await.unwrap();
            read_ping(&mut stream).await.unwrap();
        });

        let config = ClientConfig {
            max_outbound: 2,
            request_timeout: Duration::from_secs(2),
            ..ClientConfig::default()
        };
        let (client, _pushes) = Client::connect(address, config).await.unwrap();
        let first_client = client.clone();
        let first = tokio::spawn(async move { first_client.execute(vec![b"PING".to_vec()]).await });
        let second_client = client.clone();
        let second =
            tokio::spawn(async move { second_client.execute(vec![b"PING".to_vec()]).await });

        let first_result = first.await.unwrap();
        let second_result = second.await.unwrap();
        assert!(matches!(first_result, Err(ClientError::Connection(_))));
        assert!(matches!(second_result, Err(ClientError::Connection(_))));
        server.await.unwrap();
    }
}
