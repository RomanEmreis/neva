//! `tools/call` under load: throughput and latency at several concurrency
//! levels, over HTTP and over stdio.
//!
//! The per-call numbers of `request_path` say what one call costs; this says
//! what a server does with many at once, which is what the structural items of
//! <https://github.com/RomanEmreis/neva/issues/141> are to be judged by.
//!
//! Each cell runs `concurrency` workers, each sending one call at a time for as
//! long as the cell lasts, and reports completed calls per second and the
//! latency percentiles of the measured window (after a warm-up).
//!
//! - `http`: the stateless 2026-07-28 transport on `127.0.0.1`, driven by
//!   `reqwest` with the body and headers built once, so that the client side
//!   costs the same whatever the server does. Default profile only.
//! - `stdio`: [`TestClient`], the stdio transport over an in-memory pipe: one
//!   connection, `concurrency` calls in flight on it. Client and server both
//!   count here.
//!
//! The server and the load run on runtimes of their own:
//! `NEVA_LOAD_SERVER_THREADS` worker threads for the server (default 2) and
//! `NEVA_LOAD_CLIENT_THREADS` for the load (default 8), so that over HTTP the
//! server, not the load, is what runs out first.
//!
//! Scenarios, one tool each:
//!
//! - `small`: two scalar arguments, a short text back (the 369-byte call of
//!   #137);
//! - `medium`: 15 KB of arguments, a number back;
//! - `ctx`: `small`, by a tool that takes the request's `Context`;
//! - `blob`: no arguments, 256 KB of text back.
//!
//! ```text
//! cargo bench -p neva --features "testing http-server-volga http-client" --bench load
//! cargo bench -p neva --features "testing http-server-volga http-client" --bench load -- http/blob
//! ```
//!
//! A filter after `--` keeps the cells whose name contains it; several must
//! all match. `NEVA_LOAD_SECS` (default 3) and `NEVA_LOAD_WARMUP_SECS`
//! (default 1) set how long each cell runs.

use neva::prelude::*;
use neva::testing::TestClient;
use serde::Deserialize;
use serde_json::{Value, json};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

/// One element of the medium payload, as in `request_path`.
#[derive(Debug, Deserialize)]
#[allow(dead_code, reason = "read by the deserializer, not by the bench")]
struct Doc {
    id: u32,
    title: String,
    tags: Vec<String>,
    score: f64,
}

/// A tool description of the length real servers give their tools.
const DESCRIPTION: &str = "Searches the knowledge base for documents matching \
    a free-text query and returns the best matches, most relevant first. Use \
    it before answering a question about internal systems, runbooks or past \
    incidents. `limit` caps how many matches come back; the default of 10 is \
    enough for most questions, and more than 50 is rarely useful.";

/// The size of what the `blob` tool returns.
const BLOB_BYTES: usize = 256 * 1024;

/// The concurrency levels of the HTTP cells.
#[cfg(not(feature = "legacy-spec"))]
const HTTP_CONCURRENCY: [usize; 4] = [1, 16, 64, 256];

/// The concurrency levels of the stdio cells: one connection, as many calls in
/// flight on it as a client fanning out would have.
const STDIO_CONCURRENCY: [usize; 3] = [1, 16, 64];

/// A scenario: the tool it calls and the arguments it calls it with.
struct Scenario {
    label: &'static str,
    tool: &'static str,
    args: Value,
}

fn scenarios() -> Vec<Scenario> {
    let docs = (0..200)
        .map(|i| {
            json!({
                "id": i,
                "title": format!("title {i}"),
                "tags": ["a", "b", "c"],
                "score": f64::from(i) / 3.0,
            })
        })
        .collect::<Vec<_>>();
    let small = json!({ "query": "rust mcp", "limit": 10 });

    vec![
        Scenario {
            label: "small",
            tool: "search",
            args: small.clone(),
        },
        Scenario {
            label: "medium",
            tool: "index",
            args: json!({ "docs": docs }),
        },
        Scenario {
            label: "ctx",
            tool: "search_ctx",
            args: small,
        },
        Scenario {
            label: "blob",
            tool: "blob",
            args: json!({}),
        },
    ]
}

/// Text of the length `blob` returns, with the newlines and quotes a real
/// file has for the serializer to escape.
fn blob() -> Arc<str> {
    let line = "the quick brown fox \"jumps\" over the lazy dog, again and again\n";
    line.repeat(BLOB_BYTES / line.len()).into()
}

/// The server: the same tools for every transport.
fn app() -> App {
    let mut app = App::new().without_greeting();
    app.map_tool("search", |query: String, limit: i64| async move {
        format!("{query}: {limit}")
    })
    .with_arg_names(["query", "limit"])
    .with_description(DESCRIPTION);
    app.map_tool("index", |docs: Vec<Doc>| async move { docs.len() })
        .with_arg_names(["docs"])
        .with_description(DESCRIPTION);
    app.map_tool(
        "search_ctx",
        |ctx: Context, query: String, limit: i64| async move {
            format!("{query}: {limit} ({} headers)", ctx.headers.len())
        },
    )
    .with_arg_names(["query", "limit"])
    .with_description(DESCRIPTION);
    let text = blob();
    app.map_tool("blob", move || {
        let text = Arc::clone(&text);
        async move { text.to_string() }
    })
    .with_description(DESCRIPTION);
    app
}

/// How long each cell runs, from the environment.
#[derive(Clone, Copy)]
struct Timing {
    warmup: Duration,
    measure: Duration,
}

impl Timing {
    fn from_env() -> Self {
        let secs = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse().ok())
                .map_or(Duration::from_secs(default), Duration::from_secs_f64)
        };
        Self {
            warmup: secs("NEVA_LOAD_WARMUP_SECS", 1),
            measure: secs("NEVA_LOAD_SECS", 3),
        }
    }
}

/// What one cell measured.
struct Report {
    calls: usize,
    elapsed: Duration,
    latencies: Vec<Duration>,
}

impl Report {
    fn print(mut self, name: &str) {
        self.latencies.sort_unstable();
        let at = |q: f64| {
            let last = self.latencies.len().saturating_sub(1);
            // `q` is in [0, 1], so the index is in range.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let i = (last as f64 * q).round() as usize;
            self.latencies.get(i).copied().unwrap_or_default()
        };
        println!(
            "{name:<22} {:>10.0} {:>10} {:>10} {:>10} {:>10}",
            self.calls as f64 / self.elapsed.as_secs_f64(),
            fmt(at(0.5)),
            fmt(at(0.9)),
            fmt(at(0.99)),
            fmt(at(1.0)),
        );
    }
}

fn fmt(d: Duration) -> String {
    let us = d.as_secs_f64() * 1e6;
    if us < 1_000.0 {
        format!("{us:.0}us")
    } else {
        format!("{:.2}ms", us / 1e3)
    }
}

/// Runs `concurrency` workers on `rt`, each calling `call` back to back, for
/// the warm-up and then the measured window.
fn drive<F, Fut>(rt: &Runtime, timing: Timing, concurrency: usize, call: F) -> Report
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    rt.block_on(async move {
        let start = Instant::now();
        let measure_from = start + timing.warmup;
        let until = measure_from + timing.measure;

        let workers = (0..concurrency)
            .map(|_| {
                let call = call.clone();
                tokio::spawn(async move {
                    let mut latencies = Vec::new();
                    loop {
                        let sent = Instant::now();
                        if sent >= until {
                            break latencies;
                        }
                        call().await;
                        if sent >= measure_from {
                            latencies.push(sent.elapsed());
                        }
                    }
                })
            })
            .collect::<Vec<_>>();

        let mut latencies = Vec::new();
        for worker in workers {
            latencies.extend(worker.await.expect("a worker panicked"));
        }
        Report {
            calls: latencies.len(),
            elapsed: timing.measure,
            latencies,
        }
    })
}

/// A runtime of `threads` workers, named `name` for a profiler to tell apart.
fn runtime(name: &str, threads: usize) -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .thread_name(name)
        .enable_all()
        .build()
        .expect("a runtime")
}

#[cfg(not(feature = "legacy-spec"))]
mod http {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

    /// The `_meta` a 2026-07-28 client sends with every request.
    fn meta() -> Value {
        json!({
            "progressToken": 42,
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {
                "elicitation": {}, "sampling": {}, "roots": {}
            },
            "io.modelcontextprotocol/clientInfo": {
                "name": "some-client", "version": "1.2.3"
            }
        })
    }

    /// The headers a call arrives with behind a gateway: the client's own,
    /// the routing headers 2026-07-28 requires, and what a proxy adds.
    fn headers(tool: &str) -> HeaderMap {
        let token = format!("Bearer {}", "x".repeat(900));
        [
            ("accept", "application/json, text/event-stream"),
            ("content-type", "application/json"),
            ("user-agent", "some-client/1.2.3 (neva load test)"),
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", tool),
            ("authorization", &token),
            (
                "traceparent",
                "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            ),
            ("x-request-id", "9f0c1c2e-6c55-4b8e-9f43-2f6d3f1b2a7c"),
            ("x-forwarded-for", "203.0.113.7, 198.51.100.23"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "mcp.example.com"),
            ("accept-encoding", "identity"),
        ]
        .into_iter()
        .map(|(name, value)| {
            (
                HeaderName::from_static(name),
                HeaderValue::from_str(value).expect("a header value"),
            )
        })
        .collect()
    }

    /// The running server and where it listens.
    pub(super) struct Server {
        url: String,
        shutdown: neva::app::shutdown::ShutdownHandle,
        task: tokio::task::JoinHandle<()>,
    }

    impl Server {
        pub(super) fn start(rt: &Runtime) -> Self {
            // Port 0, let go and bound again: a race only with whatever else
            // is starting servers on this machine while the bench runs.
            let addr = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .expect("a free port")
                .to_string();
            let (app, shutdown) = app()
                .with_options(|o| o.with_http(|h| h.bind(&addr).with_endpoint("/mcp")))
                .with_shutdown();
            let task = rt.spawn(app.run());
            rt.block_on(async {
                let deadline = Instant::now() + Duration::from_secs(10);
                while tokio::net::TcpStream::connect(&addr).await.is_err() {
                    assert!(Instant::now() < deadline, "the server never came up");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
            Self {
                url: format!("http://{addr}/mcp"),
                shutdown,
                task,
            }
        }

        pub(super) fn stop(self, rt: &Runtime) {
            self.shutdown.shutdown();
            rt.block_on(self.task).expect("the server task panicked");
        }
    }

    /// One HTTP cell.
    pub(super) fn cell(
        server: &Server,
        rt: &Runtime,
        timing: Timing,
        scenario: &Scenario,
        concurrency: usize,
    ) -> Report {
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("an HTTP client");
        let body = bytes::Bytes::from(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "tools/call",
                "params": {
                    "name": scenario.tool,
                    "arguments": scenario.args,
                    "_meta": meta(),
                }
            }))
            .expect("a JSON body"),
        );
        let headers = headers(scenario.tool);
        let url: Arc<str> = server.url.as_str().into();

        // One call read in full first: a cell of fast failures measures
        // nothing.
        let (status, text) = rt.block_on(async {
            let resp = client
                .post(&*url)
                .headers(headers.clone())
                .body(body.clone())
                .send()
                .await
                .expect("a response");
            (resp.status(), resp.text().await.expect("a body"))
        });
        // `Accept` names both, as clients send it, so the answer is one SSE
        // event.
        let json = text.trim().strip_prefix("data:").unwrap_or(&text);
        let first: Value = serde_json::from_str(json)
            .unwrap_or_else(|err| panic!("{}: {status} {err}: {text}", scenario.label));
        assert_eq!(
            first.pointer("/result/isError"),
            Some(&Value::Bool(false)),
            "{}: {first}",
            scenario.label
        );

        drive(rt, timing, concurrency, move || {
            let client = client.clone();
            let url = Arc::clone(&url);
            let headers = headers.clone();
            let body = body.clone();
            async move {
                // Hundreds of workers connecting at once overflow the listen
                // backlog (128 on macOS), and the OS resets what does not fit,
                // at the connect or at the first write. Those connect again;
                // once up, a connection is kept for the rest of the cell, so
                // this happens in the warm-up.
                let mut attempts = 0;
                let resp = loop {
                    let request = client
                        .post(&*url)
                        .headers(headers.clone())
                        .body(body.clone());
                    match request.send().await {
                        Err(err) if err.is_request() && attempts < 100 => {
                            attempts += 1;
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                        resp => break resp.expect("a response"),
                    }
                };
                assert!(resp.status().is_success(), "{}", resp.status());
                resp.bytes().await.expect("a body");
            }
        })
    }
}

mod stdio {
    use super::*;

    /// One stdio cell. Client and server share the pipe, and the server's
    /// tasks run on `server_rt`.
    pub(super) fn cell(
        server_rt: &Runtime,
        load_rt: &Runtime,
        timing: Timing,
        scenario: &Scenario,
        concurrency: usize,
    ) -> Report {
        let client = Arc::new(
            server_rt
                .block_on(TestClient::connect(app()))
                .expect("connect"),
        );
        let tool = scenario.tool;
        let args = Arc::new(scenario.args.clone());

        let first = load_rt
            .block_on(client.tools().call(tool, Value::clone(&args)))
            .expect("a tool result");
        assert!(!first.is_error, "{}: {first:?}", scenario.label);

        let report = drive(load_rt, timing, concurrency, {
            let client = Arc::clone(&client);
            move || {
                let client = Arc::clone(&client);
                let args = Arc::clone(&args);
                async move {
                    client
                        .tools()
                        .call(tool, Value::clone(&args))
                        .await
                        .expect("a tool result");
                }
            }
        });

        let client = Arc::into_inner(client).expect("the workers are done");
        server_rt.block_on(client.shutdown()).expect("shutdown");
        report
    }
}

fn main() {
    let filters = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with('-'))
        .collect::<Vec<_>>();
    let selected = |name: &str| filters.iter().all(|f| name.contains(f.as_str()));

    let threads = |name: &str, default: usize| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let server_threads = threads("NEVA_LOAD_SERVER_THREADS", 2);
    let client_threads = threads("NEVA_LOAD_CLIENT_THREADS", 8);
    let timing = Timing::from_env();
    let server_rt = runtime("server", server_threads);
    let load_rt = runtime("load", client_threads);

    println!(
        "{server_threads} server threads, {client_threads} load threads, \
         {:?} warm-up, {:?} measured",
        timing.warmup, timing.measure
    );
    println!(
        "{:<22} {:>10} {:>10} {:>10} {:>10} {:>10}",
        "cell", "calls/s", "p50", "p90", "p99", "max"
    );

    let scenarios = scenarios();

    #[cfg(not(feature = "legacy-spec"))]
    {
        let cells = scenarios
            .iter()
            .flat_map(|s| HTTP_CONCURRENCY.map(|c| (s, c, format!("http/{}/c{c}", s.label))))
            .filter(|(_, _, name)| selected(name))
            .collect::<Vec<_>>();
        if !cells.is_empty() {
            let server = http::Server::start(&server_rt);
            for (scenario, concurrency, name) in cells {
                http::cell(&server, &load_rt, timing, scenario, concurrency).print(&name);
            }
            server.stop(&server_rt);
        }
    }

    for scenario in &scenarios {
        for concurrency in STDIO_CONCURRENCY {
            let name = format!("stdio/{}/c{concurrency}", scenario.label);
            if selected(&name) {
                stdio::cell(&server_rt, &load_rt, timing, scenario, concurrency).print(&name);
            }
        }
    }
}
