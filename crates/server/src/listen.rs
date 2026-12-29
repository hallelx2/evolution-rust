use std::io;

use tokio::net::{lookup_host, TcpListener, TcpSocket};

/// Connections that may wait to be accepted. The standard library's 128 drops
/// part of a larger burst, and a dropped client only tries again a second
/// later. The kernel lowers this to its own limit, `net.core.somaxconn`.
const WAITING: u32 = 4096;

/// Listen on an address such as `0.0.0.0:8080`, or `localhost:8080`.
pub async fn listen(address: &str) -> io::Result<TcpListener> {
    let mut failure = io::Error::new(io::ErrorKind::InvalidInput, "no address to listen on");
    for address in lookup_host(address).await? {
        let socket = if address.is_ipv4() {
            TcpSocket::new_v4()?
        } else {
            TcpSocket::new_v6()?
        };
        // A restart must not wait for the old connections to time out.
        #[cfg(unix)]
        socket.set_reuseaddr(true)?;
        match socket.bind(address).and_then(|()| socket.listen(WAITING)) {
            Ok(listener) => return Ok(listener),
            Err(err) => failure = err,
        }
    }
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::net::TcpStream;

    /// Nobody accepts here, so every connection has to wait.
    #[tokio::test]
    async fn a_burst_of_connections_is_not_dropped() {
        let listener = listen("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut burst = tokio::task::JoinSet::new();
        for _ in 0..400 {
            // A dropped connection is only retried after a second.
            burst.spawn(async move {
                tokio::time::timeout(Duration::from_millis(900), TcpStream::connect(address)).await
            });
        }
        let mut open = Vec::new();
        while let Some(connected) = burst.join_next().await {
            open.push(connected.unwrap().expect("dropped").unwrap());
        }
        assert_eq!(open.len(), 400);
    }
}
