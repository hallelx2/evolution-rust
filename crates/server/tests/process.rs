//! The server as Docker runs it: asked if it is healthy, then asked to stop.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SERVER: &str = env!("CARGO_BIN_EXE_evolution-server");

fn healthy(address: &str) -> bool {
    let mut check = Command::new(SERVER);
    check.arg("healthcheck").env("BIND_ADDR", address);
    check.stderr(Stdio::null()).status().unwrap().success()
}

#[test]
fn it_reports_health_and_stops_when_asked() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = free.local_addr().unwrap().to_string();
    drop(free);
    assert!(!healthy(&address), "nothing is running yet");

    let mut server = Command::new(SERVER)
        .env("BIND_ADDR", &address)
        .env("DATABASE_URL", "sqlite::memory:")
        .env("WHATSAPP_ENGINE", "mock")
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !healthy(&address) {
        assert!(started.elapsed() < Duration::from_secs(20), "never healthy");
        std::thread::sleep(Duration::from_millis(50));
    }

    // A connection left open must not hold it up for long.
    let _idle = std::net::TcpStream::connect(&address).unwrap();
    let asked = Instant::now();
    let pid = server.id().to_string();
    assert!(Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap()
        .success());
    let status = server.wait().unwrap();
    assert!(status.success(), "{status}");
    assert!(
        asked.elapsed() < Duration::from_secs(8),
        "Docker would have killed it"
    );
}
