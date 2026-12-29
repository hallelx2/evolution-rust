//! Keep-alive HTTP/1.1 load generator for `bench/real`.
//!
//! Usage: `loadgen <host:port> <concurrency> <total> <spec.json>`
//! The spec is `{"method", "path", "headers": {}, "body"}`. `{n}` in the path
//! or body becomes the request number, so every message can have its own id,
//! and `{chat}` cycles through 100 values.
//! Prints one JSON line with throughput and latency percentiles.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

struct Spec {
    host: String,
    head: String,
    path: String,
    headers: String,
    body: String,
}

impl Spec {
    fn load(host: &str, file: &str) -> Result<Self, BoxError> {
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let text = |key: &str| raw[key].as_str().unwrap_or_default().to_string();
        let mut headers = String::new();
        for (name, value) in raw["headers"].as_object().into_iter().flatten() {
            headers += &format!("{name}: {}\r\n", value.as_str().unwrap_or_default());
        }
        Ok(Self {
            host: host.to_string(),
            head: text("method"),
            path: text("path"),
            headers,
            body: text("body"),
        })
    }

    fn render(&self, n: usize) -> Vec<u8> {
        let (chat, n) = ((n % 100).to_string(), n.to_string());
        let fill = |text: &str| text.replace("{n}", &n).replace("{chat}", &chat);
        let (path, body) = (fill(&self.path), fill(&self.body));
        let (head, host, headers, length) = (&self.head, &self.host, &self.headers, body.len());
        format!(
            "{head} {path} HTTP/1.1\r\nhost: {host}\r\n{headers}\
             content-type: application/json\r\ncontent-length: {length}\r\n\r\n{body}"
        )
        .into_bytes()
    }
}

/// Read one response and return its status. Handles content-length and chunked.
async fn read_response(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<u16, BoxError> {
    buf.clear();
    let mut chunk = [0u8; 16 * 1024];
    let mut head: Option<(usize, u16, Option<usize>)> = None;
    loop {
        if head.is_none() {
            if let Some(at) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                let text = std::str::from_utf8(&buf[..at])?.to_ascii_lowercase();
                let status = text.split(' ').nth(1).ok_or("no status")?.parse()?;
                let length = text
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map(|value| value.trim().parse())
                    .transpose()?;
                head = Some((at + 4, status, length));
            }
        }
        if let Some((start, status, length)) = head {
            let done = match length {
                Some(length) => buf.len() >= start + length,
                None => buf[start..].ends_with(b"0\r\n\r\n"),
            };
            if done {
                return Ok(status);
            }
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err("connection closed".into());
        }
        buf.extend_from_slice(&chunk[..read]);
    }
}

async fn client(spec: Arc<Spec>, next: Arc<AtomicUsize>, total: usize) -> (Vec<f64>, usize) {
    let mut latencies = Vec::new();
    let mut errors = 0;
    let mut stream: Option<TcpStream> = None;
    let mut buf = Vec::with_capacity(16 * 1024);
    loop {
        let n = next.fetch_add(1, Ordering::Relaxed);
        if n >= total {
            return (latencies, errors);
        }
        let sent = Instant::now();
        let call = async {
            let mut conn = match stream.take() {
                Some(conn) => conn,
                None => TcpStream::connect(&spec.host).await?,
            };
            conn.set_nodelay(true)?;
            conn.write_all(&spec.render(n)).await?;
            let status = read_response(&mut conn, &mut buf).await?;
            Ok::<_, BoxError>((conn, status))
        };
        match tokio::time::timeout(Duration::from_secs(30), call).await {
            Ok(Ok((conn, status))) => {
                stream = Some(conn);
                if (200..300).contains(&status) {
                    latencies.push(sent.elapsed().as_secs_f64() * 1000.0);
                } else {
                    errors += 1;
                }
            }
            _ => errors += 1,
        }
    }
}

fn percentile(sorted: &[f64], pct: f64) -> f64 {
    let last = sorted.len().saturating_sub(1);
    let at = (last as f64 * pct).round() as usize;
    sorted.get(at).copied().unwrap_or_default()
}

#[tokio::main]
async fn main() -> Result<(), BoxError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [addr, concurrency, total, spec] = args.as_slice() else {
        return Err("usage: loadgen <host:port> <concurrency> <total> <spec.json>".into());
    };
    let total: usize = total.parse()?;
    let spec = Arc::new(Spec::load(addr, spec)?);
    let next = Arc::new(AtomicUsize::new(0));
    let started = Instant::now();
    let mut clients = tokio::task::JoinSet::new();
    for _ in 0..concurrency.parse::<usize>()? {
        clients.spawn(client(Arc::clone(&spec), Arc::clone(&next), total));
    }
    let mut latencies = Vec::with_capacity(total);
    let mut errors = 0;
    while let Some(done) = clients.join_next().await {
        let (some, failed) = done?;
        latencies.extend(some);
        errors += failed;
    }
    let elapsed = started.elapsed().as_secs_f64();
    latencies.sort_by(f64::total_cmp);
    println!(
        "{}",
        serde_json::json!({
            "ok": latencies.len(),
            "errors": errors,
            "elapsed_s": elapsed,
            "rps": latencies.len() as f64 / elapsed,
            "p50_ms": percentile(&latencies, 0.50),
            "p99_ms": percentile(&latencies, 0.99),
        })
    );
    Ok(())
}
