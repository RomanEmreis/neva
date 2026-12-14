//! Request-scoped notifications over stdio (MCP 2026-07-28): the progress and
//! log messages a tool emits go through the transport, so they reach a client
//! connected over the in-memory pipe (#181).
//!
//! Its own file because the notification layer is installed as the process-wide
//! default subscriber.
#![cfg(all(not(feature = "legacy-spec"), feature = "testing", feature = "tracing"))]

use neva::types::notification::{self, LoggingLevel, Notification};
use neva::types::{Meta, ProgressToken};
use neva::{App, Client, testing::TestClient};
use std::time::Duration;
use tracing_subscriber::prelude::*;

#[tokio::test]
async fn a_tools_progress_and_log_messages_reach_the_client() {
    tracing_subscriber::registry()
        .with(notification::fmt::layer())
        .init();

    let mut app = App::new();
    app.map_tool("report", |token: Meta<ProgressToken>| async move {
        tracing::info!(target: "progress", token = %token, value = 1, total = 2);
        tracing::warn!(logger = "tool", "halfway");
        tracing::debug!(logger = "tool", "below the requested level");
        tracing::info!(target: "progress", token = %token, value = 2, total = 2);
        "done"
    });

    #[allow(deprecated, reason = "request-scoped logging is what this tests")]
    let client = Client::new().with_options(|opt| opt.with_log_level(LoggingLevel::Info));
    let mut client = TestClient::connect_with(app, client)
        .await
        .expect("connect");

    // After `connect`: with `tracing` on, `connect` puts handlers of its own
    // on these two methods, in place of any subscribed before it.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Notification>();
    for method in ["notifications/progress", "notifications/message"] {
        let tx = tx.clone();
        client.subscribe(method, move |notification| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(notification);
            }
        });
    }

    let resp = client.tools().call("report", ()).await.expect("tools/call");
    assert_eq!(
        resp.content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.as_str()),
        Some("done")
    );

    let mut got = Vec::new();
    while got.len() < 3 {
        let notification = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a notification within 5s")
            .expect("the handlers are still registered");
        got.push(notification);
    }

    // In the order they were emitted, and without the debug message between.
    let methods = got.iter().map(|n| n.method.as_str()).collect::<Vec<_>>();
    assert_eq!(
        methods,
        [
            "notifications/progress",
            "notifications/message",
            "notifications/progress"
        ]
    );
    let params = |i: usize| got[i].params.clone().unwrap_or_default();
    assert_eq!(params(0)["progress"], 1.0);
    assert_eq!(params(1)["level"], "warning");
    assert_eq!(params(1)["data"]["message"], "halfway");
    assert_eq!(params(2)["progress"], 2.0);

    client.shutdown().await.expect("shutdown");
}
