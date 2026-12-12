//! What the integration tests share: a listener for each server they start,
//! and a wait for it to come up.
//!
//! Each test that uses it declares `mod common;`. Cargo builds this file as a
//! test target of its own as well, one with no tests, which is all the gate
//! below is for: without an HTTP transport there is no server to wait for.
#![cfg(any(feature = "http-server-volga", feature = "http-client"))]
#![allow(dead_code, reason = "each test binary uses a part of it")]

use std::net::TcpListener;
use std::time::Duration;

/// A listener on `127.0.0.1`, on a port the OS picked, and its address.
///
/// The server is handed the listener itself
/// (`HttpServer::with_listener`), so the port is held from here on: no other
/// socket can take it between the test learning it and the server serving on
/// it (#159).
pub(crate) fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port from the OS");
    let addr = listener
        .local_addr()
        .expect("a bound listener has an address")
        .to_string();
    (listener, addr)
}

/// Waits for the server `server` runs to take connections at `addr`.
///
/// Fails as soon as the server stops rather than waiting out the deadline.
/// The listener takes connections into its backlog from the moment it is
/// bound, so this mostly checks that the server did not stop on the way up.
pub(crate) async fn serving<T>(addr: &str, server: &tokio::task::JoinHandle<T>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            !server.is_finished(),
            "the server at {addr} stopped before it took a connection"
        );
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the server at {addr} never came up"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
