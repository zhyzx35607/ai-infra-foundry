use std::{collections::HashSet, env, error::Error, fmt, time::Duration};

use resp3_pipeline_client::{Client, ClientConfig, DecodeLimits, PushReceiver, RespValue};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};

#[derive(Clone, Copy)]
struct Options {
    requests: usize,
    cancel_every: usize,
    fragment_max: usize,
    seed: u64,
    timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            requests: 10_000,
            cancel_every: 7,
            fragment_max: 3,
            seed: 155,
            timeout: Duration::from_secs(120),
        }
    }
}

#[derive(Debug)]
struct HarnessError(String);

impl fmt::Display for HarnessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for HarnessError {}

fn fail(message: impl Into<String>) -> HarnessError {
    HarnessError(message.into())
}

fn parse_options() -> Result<Options, Box<dyn Error + Send + Sync>> {
    let mut options = Options::default();
    let mut args = env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| fail(format!("missing value for {flag}")))?;
        match flag.as_str() {
            "--requests" => options.requests = value.parse()?,
            "--cancel-every" => options.cancel_every = value.parse()?,
            "--fragment-max" => options.fragment_max = value.parse()?,
            "--seed" => options.seed = value.parse()?,
            "--timeout-ms" => options.timeout = Duration::from_millis(value.parse()?),
            _ => return Err(fail(format!("unknown option {flag}")).into()),
        }
    }

    if options.requests == 0 {
        return Err(fail("--requests must be greater than zero").into());
    }
    if options.fragment_max == 0 {
        return Err(fail("--fragment-max must be greater than zero").into());
    }
    if options.timeout.is_zero() {
        return Err(fail("--timeout-ms must be greater than zero").into());
    }
    Ok(options)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let options = parse_options()?;
    timeout(options.timeout, run_stress(options))
        .await
        .map_err(|_| fail("stress run exceeded its configured timeout"))??;
    Ok(())
}

async fn run_stress(options: Options) -> Result<(), Box<dyn Error + Send + Sync>> {
    let outbound_limit = 128;
    let batch_size = outbound_limit;
    let push_ids = (1..=options.requests)
        .filter(|id| id % 11 == 0)
        .collect::<Vec<_>>();
    let expected_pushes = push_ids.len();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (ready_sender, mut ready_receiver) = mpsc::channel(1);
    let (release_sender, release_receiver) = mpsc::channel(1);
    let server = tokio::spawn(async move {
        scripted_server(
            listener,
            options.requests,
            batch_size,
            options.fragment_max,
            options.seed,
            ready_sender,
            release_receiver,
        )
        .await
    });

    let config = ClientConfig {
        max_outbound: outbound_limit,
        max_pushes: expected_pushes.max(1),
        request_timeout: options.timeout,
        ..ClientConfig::default()
    };
    let (client, pushes) = Client::connect(address, config).await?;
    let push_limit = pushes.max_capacity();
    let push_collector = tokio::spawn(collect_pushes(pushes, push_ids));

    let mut tasks: Vec<(
        usize,
        JoinHandle<Result<RespValue, resp3_pipeline_client::ClientError>>,
    )> = Vec::with_capacity(options.requests);
    for id in 1..=options.requests {
        let client = client.clone();
        tasks.push((
            id,
            tokio::spawn(async move {
                client
                    .execute(vec![b"REQ".to_vec(), id.to_string().into_bytes()])
                    .await
            }),
        ));
    }

    let mut canceled = 0usize;
    for batch_start in (0..options.requests).step_by(batch_size) {
        let batch_end = (batch_start + batch_size).min(options.requests);
        let Some(received_ids) = ready_receiver.recv().await else {
            return match server.await {
                Ok(Err(error)) => Err(error),
                Ok(Ok(())) => Err(fail("scripted server stopped before its next batch").into()),
                Err(error) => Err(error.into()),
            };
        };
        if received_ids.len() != batch_end - batch_start {
            return Err(fail(format!(
                "server batch size mismatch: received {}, expected {}",
                received_ids.len(),
                batch_end - batch_start
            ))
            .into());
        }
        for id in received_ids {
            if options.cancel_every != 0 && id % options.cancel_every == 0 {
                tasks[id - 1].1.abort();
                canceled += 1;
            }
        }
        release_sender
            .send(())
            .await
            .map_err(|_| fail("scripted server stopped before replies were released"))?;
    }

    let mut miscorrelations = 0usize;
    let mut server_errors = 0usize;
    for (id, task) in tasks {
        if options.cancel_every != 0 && id % options.cancel_every == 0 {
            if !task.await.unwrap_err().is_cancelled() {
                return Err(fail(format!("request {id} was not canceled")).into());
            }
            continue;
        }

        match task.await?? {
            RespValue::BlobString(reply) if reply == format!("reply:{id}").as_bytes() => {}
            RespValue::SimpleError(message)
                if id % 997 == 0 && message == format!("ERR scripted failure {id}") =>
            {
                server_errors += 1;
            }
            _ => miscorrelations += 1,
        }
    }

    let received_pushes = push_collector.await??;
    let stats = client.stats();
    if received_pushes != expected_pushes {
        return Err(fail(format!(
            "push count mismatch: received {received_pushes}, expected {expected_pushes}"
        ))
        .into());
    }
    if stats.dropped_pushes != 0 {
        return Err(fail(format!(
            "client dropped {} push messages",
            stats.dropped_pushes
        ))
        .into());
    }
    if stats.max_outbound_observed > outbound_limit
        || stats.max_pushes_observed > push_limit
        || stats.current_outbound != 0
    {
        return Err(fail(format!("queue bound invariant failed: {stats:?}")).into());
    }
    if stats.replies_consumed != options.requests as u64 {
        return Err(fail(format!(
            "reply drain mismatch: consumed {}, expected {}",
            stats.replies_consumed, options.requests
        ))
        .into());
    }
    if miscorrelations != 0 {
        return Err(fail(format!("observed {miscorrelations} reply miscorrelations")).into());
    }

    drop(client);
    server.await??;
    exercise_oversized_frame(options.timeout).await?;

    println!(
        "PASS requests={} canceled={} server_errors={} pushes={} miscorrelations={} outbound_high_water={} push_high_water={} replies_consumed={} oversized_rejected=true clean_teardown=true",
        options.requests,
        canceled,
        server_errors,
        received_pushes,
        miscorrelations,
        stats.max_outbound_observed,
        stats.max_pushes_observed,
        stats.replies_consumed,
    );
    Ok(())
}

async fn collect_pushes(
    mut receiver: PushReceiver,
    expected_ids: Vec<usize>,
) -> Result<usize, Box<dyn Error + Send + Sync>> {
    let expected = expected_ids.into_iter().collect::<HashSet<_>>();
    let mut received = HashSet::with_capacity(expected.len());
    while received.len() < expected.len() {
        let push = receiver
            .recv()
            .await
            .ok_or_else(|| fail("push stream closed before all pushes arrived"))?;
        match push {
            RespValue::Push(values)
                if values.len() == 2
                    && values[0] == RespValue::SimpleString("invalidate".to_owned())
                    && matches!(values[1], RespValue::Integer(_)) =>
            {
                let RespValue::Integer(id) = values[1] else {
                    unreachable!("guard checks the push id type")
                };
                let id = usize::try_from(id)?;
                if !expected.contains(&id) || !received.insert(id) {
                    return Err(fail(format!("unexpected or duplicate push id {id}")).into());
                }
            }
            other => return Err(fail(format!("unexpected push frame: {other:?}")).into()),
        }
    }
    if received != expected {
        return Err(fail("push ids did not match the scripted requests").into());
    }
    Ok(received.len())
}

async fn scripted_server(
    listener: TcpListener,
    requests: usize,
    batch_size: usize,
    fragment_max: usize,
    seed: u64,
    ready: mpsc::Sender<Vec<usize>>,
    mut release: mpsc::Receiver<()>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let (mut stream, _) = listener.accept().await?;
    stream.set_nodelay(true)?;
    let mut decoder = resp3_pipeline_client::RespDecoder::new(DecodeLimits::default());
    let mut read_through = 0usize;
    let mut rng = seed;
    let mut seen = HashSet::with_capacity(requests);
    while read_through < requests {
        let batch_end = (read_through + batch_size).min(requests);
        let ids = read_request_ids(&mut stream, &mut decoder, batch_end - read_through).await?;
        for id in &ids {
            if *id == 0 || *id > requests || !seen.insert(*id) {
                return Err(fail(format!("invalid or duplicate request id {id}")).into());
            }
        }
        read_through = batch_end;
        ready
            .send(ids.clone())
            .await
            .map_err(|_| fail("stress harness stopped before receiving a server batch"))?;
        release
            .recv()
            .await
            .ok_or_else(|| fail("stress harness stopped before releasing server replies"))?;

        for id in ids {
            if id % 11 == 0 {
                let push = format!(">2\r\n+invalidate\r\n:{id}\r\n").into_bytes();
                write_fragmented(&mut stream, &push, fragment_max, &mut rng).await?;
            }

            let response = if id % 997 == 0 {
                format!("-ERR scripted failure {id}\r\n").into_bytes()
            } else {
                let body = format!("reply:{id}");
                format!("${}\r\n{body}\r\n", body.len()).into_bytes()
            };
            write_fragmented(&mut stream, &response, fragment_max, &mut rng).await?;
        }
    }

    if seen.len() != requests {
        return Err(fail(format!(
            "server saw {} distinct requests, expected {requests}",
            seen.len()
        ))
        .into());
    }
    let mut final_byte = [0u8; 1];
    if stream.read(&mut final_byte).await? != 0 {
        return Err(fail("client kept the connection open after all callers completed").into());
    }
    Ok(())
}

async fn read_request_ids(
    stream: &mut TcpStream,
    decoder: &mut resp3_pipeline_client::RespDecoder,
    count: usize,
) -> Result<Vec<usize>, Box<dyn Error + Send + Sync>> {
    let mut buffer = [0u8; 8192];
    let mut ids = Vec::with_capacity(count);
    while ids.len() < count {
        while let Some(value) = decoder.decode()? {
            let id = match value {
                RespValue::Array(args) if args.len() == 2 => match (&args[0], &args[1]) {
                    (RespValue::BlobString(command), RespValue::BlobString(encoded_id))
                        if command == b"REQ" =>
                    {
                        std::str::from_utf8(encoded_id)?.parse()?
                    }
                    _ => return Err(fail("malformed request arguments").into()),
                },
                _ => return Err(fail("client command was not an array").into()),
            };
            ids.push(id);
            if ids.len() == count {
                break;
            }
        }
        if ids.len() == count {
            break;
        }
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            return Err(fail("client closed before sending all requests").into());
        }
        decoder.feed(&buffer[..read])?;
    }
    Ok(ids)
}

async fn write_fragmented(
    stream: &mut TcpStream,
    frame: &[u8],
    max_fragment: usize,
    state: &mut u64,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut offset = 0;
    while offset < frame.len() {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let fragment = ((*state >> 32) as usize % max_fragment) + 1;
        let end = (offset + fragment).min(frame.len());
        stream.write_all(&frame[offset..end]).await?;
        offset = end;
    }
    Ok(())
}

async fn exercise_oversized_frame(
    test_timeout: Duration,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await?;
        stream.set_nodelay(true)?;
        let mut decoder = resp3_pipeline_client::RespDecoder::new(DecodeLimits::default());
        let _ = read_request_ids(&mut stream, &mut decoder, 1).await?;
        stream.write_all(b"$128\r\n").await?;
        stream.write_all(&[b'x'; 128]).await?;
        stream.write_all(b"\r\n").await?;
        let mut final_byte = [0u8; 1];
        let _ = stream.read(&mut final_byte).await?;
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    });

    let config = ClientConfig {
        request_timeout: test_timeout,
        decode_limits: DecodeLimits {
            max_frame_bytes: 64,
            max_bulk_bytes: 64,
            ..DecodeLimits::default()
        },
        ..ClientConfig::default()
    };
    let (client, _pushes) = Client::connect(address, config).await?;
    let result = client.execute(vec![b"REQ".to_vec(), b"1".to_vec()]).await;
    if !matches!(
        result,
        Err(resp3_pipeline_client::ClientError::Connection(_))
    ) {
        return Err(fail(format!("oversized frame was not rejected: {result:?}")).into());
    }
    drop(client);
    server.await??;
    Ok(())
}
