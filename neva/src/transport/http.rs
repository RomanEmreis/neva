//! Streamable HTTP transport implementation

#[cfg(feature = "http-client")]
use http::HeaderMap;

use crate::{
    error::{Error, ErrorCode},
    shared::MemChr,
    types::Message,
};
use futures_util::TryFutureExt;
use std::fmt::Display;
use tokio::sync::mpsc::{self, Receiver, Sender};
use tokio_util::sync::CancellationToken;

#[cfg(feature = "http-server")]
use std::time::Duration;

use super::{Receiver as TransportReceiver, Sender as TransportSender, Transport, TransportHandle};

#[cfg(feature = "http-server")]
use super::DrainSignal;

#[cfg(all(feature = "http-client", feature = "client-tls"))]
use crate::transport::http::client::tls_config::{
    ClientTlsConfig, TlsConfig as McpClientTlsConfig,
};

#[cfg(all(feature = "http-server-volga", feature = "server-tls"))]
pub use volga::tls::{DevCertMode, TlsConfig};

#[cfg(feature = "http-server-volga")]
pub use server::VolgaEngine;

#[cfg(feature = "http-server")]
pub use core::{
    context::HttpContext,
    engine::HttpEngine,
    handlers,
    types::{EventId, HttpRequest, HttpResponse, StreamResponse},
};

#[cfg(feature = "http-server")]
#[allow(deprecated)]
pub use core::types::SseResponse;

#[cfg(feature = "http-client")]
pub(crate) mod client;
#[cfg(feature = "http-server")]
pub mod core;
#[cfg(feature = "http-server-volga")]
pub(crate) mod server;

#[cfg(feature = "http-client")]
pub(super) const MCP_SESSION_ID: &str = "Mcp-Session-Id";

/// JSON-RPC method name carried on every outbound HTTP request under
/// MCP 2026-07-28. Allows reverse proxies and load balancers to
/// route without parsing the request body.
///
/// Visible to both sides: the client sends it, and the server must check it
/// against the body it actually dispatches, or an intermediary's routing
/// decision could be made on a method the body never invokes.
#[cfg(not(feature = "legacy-spec"))]
pub(crate) const MCP_METHOD: &str = "Mcp-Method";

/// Entity name -- the tool/prompt name or resource URI -- carried on the
/// requests that have one under MCP 2026-07-28. Validated server-side for
/// the same reason as [`MCP_METHOD`].
#[cfg(not(feature = "legacy-spec"))]
pub(crate) const MCP_NAME: &str = "Mcp-Name";

/// Marks a header value as Base64-encoded UTF-8: `=?base64?{value}?=`.
#[cfg(not(feature = "legacy-spec"))]
pub(crate) const B64_PREFIX: &str = "=?base64?";
/// Closing half of [`B64_PREFIX`].
#[cfg(not(feature = "legacy-spec"))]
pub(crate) const B64_SUFFIX: &str = "?=";

/// Encodes `raw` for use as an HTTP header value, per the spec's value-encoding
/// rules.
///
/// A value travels as it was written when it is visible ASCII, space or
/// horizontal tab, with no leading or trailing whitespace. Anything else -- and
/// any plain value that would otherwise be mistaken for the sentinel -- travels
/// Base64-encoded.
///
/// The safe set is the one the spec states, quoting RFC 9110: visible ASCII
/// (0x21-0x7E), space (0x20) and horizontal tab (0x09). HTAB is in it, so an
/// interior tab is sent as it came; RFC 9110's `field-content` admits `HTAB`
/// between field-vchars, and nothing there lets a recipient rewrite it. The
/// spec's list of reasons to encode -- non-ASCII, control characters,
/// leading/trailing whitespace -- is introduced with "e.g." and describes the
/// ways a value falls outside that set, so it does not withdraw the tab it just
/// admitted. An *edge* tab is still encoded, by the leading/trailing whitespace
/// rule rather than by the safe set.
#[cfg(all(feature = "http-client", not(feature = "legacy-spec")))]
pub(crate) fn encode_header_value(raw: &str) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let safe = !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b == b'\t' || (0x20..=0x7E).contains(&b))
        && !raw.starts_with([' ', '\t'])
        && !raw.ends_with([' ', '\t']);
    let sentinel_lookalike = raw.starts_with(B64_PREFIX) && raw.ends_with(B64_SUFFIX);

    if safe && !sentinel_lookalike {
        raw.to_owned()
    } else {
        format!("{B64_PREFIX}{}{B64_SUFFIX}", STANDARD.encode(raw))
    }
}

/// Reverses [`encode_header_value`], so a header can be compared to the body
/// value it mirrors.
///
/// Returns `None` when the sentinel is present but its payload is not valid
/// Base64-encoded UTF-8 -- the value claims an encoding it does not honor, and
/// the caller must reject rather than guess.
#[cfg(all(feature = "http-server", not(feature = "legacy-spec")))]
pub(crate) fn decode_header_value(value: &str) -> Option<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let Some(payload) = value
        .strip_prefix(B64_PREFIX)
        .and_then(|v| v.strip_suffix(B64_SUFFIX))
    else {
        return Some(value.to_owned());
    };
    STANDARD
        .decode(payload)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

/// Protocol-version routing header, required on every POST under
/// MCP 2026-07-28. Lets proxies route and lets the server reject
/// mismatched clients. Visible to both client (sends it) and server
/// (validates it), so it is not gated on `http-client`.
#[cfg(not(feature = "legacy-spec"))]
pub(crate) const MCP_PROTOCOL_VERSION: &str = "MCP-Protocol-Version";

/// `X-Content-Type-Options: nosniff`, sent on every SSE response.
///
/// A browser client reading the stream with `fetch()` is the case this exists
/// for: without the header Firefox buffers the body to sniff its type, and an
/// SSE stream that stays open never reaches the size that ends the sniff -- so
/// no event is delivered and the connection simply appears to hang. Chrome does
/// not sniff a declared `text/event-stream`, which is what makes the failure
/// look like a browser quirk rather than a missing header.
///
/// Non-browser consumers (neva's own client, an SDK proxy) never sniff, so this
/// costs them nothing. It is also the ordinary hardening answer for any
/// endpoint whose content type must be taken at its word.
#[cfg(feature = "http-server-volga")]
pub(crate) const CONTENT_TYPE_OPTIONS: (&str, &str) = ("X-Content-Type-Options", "nosniff");

const DEFAULT_ADDR: &str = "127.0.0.1:3000";
const DEFAULT_MCP_ENDPOINT: &str = "/mcp";

/// Default number of SSE events buffered per stream for Last-Event-ID replay.
#[cfg(feature = "http-server")]
pub(crate) const DEFAULT_SSE_BUFFER_CAPACITY: usize = 64;
/// Default number of tracked SSE events queued for a live connection.
#[cfg(feature = "http-server")]
pub(crate) const DEFAULT_SSE_LIVE_QUEUE_CAPACITY: usize = 256;
/// Default number of ephemeral log events queued for a live connection.
#[cfg(feature = "http-server")]
pub(crate) const DEFAULT_SSE_LOG_QUEUE_CAPACITY: usize = 256;
/// Default interval between stale SSE session cleanup sweeps.
#[cfg(feature = "http-server")]
pub(crate) const DEFAULT_SSE_CLEANUP_INTERVAL: Duration = Duration::from_secs(300);
/// Default inactivity TTL for disconnected SSE sessions before eviction.
#[cfg(feature = "http-server")]
pub(crate) const DEFAULT_SSE_SESSION_TTL: Duration = Duration::from_secs(1800);

#[inline]
#[cfg(feature = "http-client")]
pub(super) fn get_mcp_session_id(headers: &HeaderMap) -> Option<uuid::Uuid> {
    headers
        .get(MCP_SESSION_ID)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
}

/// HTTP type
#[derive(Debug, Clone, Copy)]
pub(crate) enum HttpProto {
    Http,
    #[cfg(any(feature = "server-tls", feature = "client-tls"))]
    Https,
}

/// The Streamable HTTP server transport, served by an [`HttpEngine`].
///
/// `HttpServer::new` builds one on the Volga engine with `DefaultClaims`;
/// [`HttpServer::from_engine`](Self::from_engine) takes another engine. It is handed to the
/// server with [`McpOptions::set_http`](crate::app::options::McpOptions::set_http), or built
/// in place with `McpOptions::with_http`.
///
/// # Example
/// ```no_run
/// # #[cfg(feature = "http-server-volga")] {
/// use neva::App;
/// use neva::transport::HttpServer;
///
/// let app = App::new()
///     .with_options(|opt| opt.set_http(HttpServer::new("127.0.0.1:3000").with_endpoint("/mcp")));
/// # }
/// ```
#[cfg(feature = "http-server")]
pub struct HttpServer<C, E>
where
    E: HttpEngine,
{
    url: ServiceUrl,
    /// `Some` from construction until `start` moves the engine into its task.
    engine: Option<E>,
    sse_buffer_capacity: usize,
    sse_live_queue_capacity: usize,
    sse_log_queue_capacity: usize,
    sse_cleanup_interval: Duration,
    sse_session_ttl: Duration,
    /// `None` means "derive from the bind address" -- see
    /// [`Self::with_allowed_origins`].
    origin_policy: Option<core::origin::OriginPolicy>,
    /// Handed to the engine through [`HttpContext`], and bound by the `App`
    /// to its registry once the runtime is built.
    scope_gate: core::auth::ScopeGate,
    #[cfg(feature = "server-oauth")]
    oauth: Option<core::oauth::OAuthResourceOptions>,
    sender: HttpSender,
    receiver: HttpReceiver,
    _claims: std::marker::PhantomData<fn() -> C>,
}

/// The Streamable HTTP client transport.
///
/// Configured through [`McpOptions::with_http`](crate::client::options::McpOptions::with_http)
/// of the client.
///
/// # Example
/// ```no_run
/// use neva::Client;
///
/// let client = Client::new()
///     .with_options(|opt| opt.with_http(|http| http
///         .bind("127.0.0.1:3000")
///         .with_endpoint("/mcp")));
/// ```
#[cfg(feature = "http-client")]
pub struct HttpClient {
    url: ServiceUrl,
    access_token: Option<Box<[u8]>>,
    #[cfg(not(feature = "legacy-spec"))]
    peer_mode: crate::shared::PeerMode,
    #[cfg(all(not(feature = "legacy-spec"), feature = "http-client"))]
    param_headers: crate::shared::param_headers::Registry,
    #[cfg(feature = "client-oauth")]
    oauth: Option<client::oauth::OAuthClientConfig>,
    #[cfg(feature = "client-tls")]
    tls_config: Option<McpClientTlsConfig>,
    sender: HttpSender,
    receiver: HttpReceiver,
}

/// Where an MCP endpoint is served, kept as the one string a request, a label
/// or a manifest uses: `proto://addr` followed by the endpoint.
#[derive(Debug, Clone)]
pub(crate) struct ServiceUrl {
    url: String,
    proto: HttpProto,
    /// Where the address sits in `url`; the endpoint is the rest.
    addr: std::ops::Range<usize>,
    /// The address is a listener's: the server is reached there, so
    /// [`set_addr`](Self::set_addr) leaves it alone.
    addr_pinned: bool,
}

#[cfg(feature = "http-client")]
pub(super) struct ClientRuntimeContext {
    url: ServiceUrl,
    tx: Sender<Result<Message, Error>>,
    rx: Receiver<Message>,
    access_token: Option<Box<[u8]>>,
    #[cfg(not(feature = "legacy-spec"))]
    pub(super) peer_mode: crate::shared::PeerMode,
    #[cfg(all(not(feature = "legacy-spec"), feature = "http-client"))]
    pub(super) param_headers: crate::shared::param_headers::Registry,
    #[cfg(feature = "client-oauth")]
    oauth: Option<std::sync::Arc<client::oauth::OAuthSession>>,
    #[cfg(feature = "client-tls")]
    tls_config: Option<ClientTlsConfig>,
}

/// Represents HTTP sender
pub(crate) struct HttpSender {
    tx: Sender<Message>,
    rx: Option<Receiver<Message>>,
}

/// Represents HTTP receiver
pub(crate) struct HttpReceiver {
    tx: Sender<Result<Message, Error>>,
    rx: Receiver<Result<Message, Error>>,
}

#[cfg(feature = "http-server")]
impl<C, E> std::fmt::Debug for HttpServer<C, E>
where
    E: HttpEngine + std::fmt::Debug,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpServer")
            .field("url", &self.url)
            .field("engine", &self.engine)
            .field("sse_buffer_capacity", &self.sse_buffer_capacity)
            .field("sse_live_queue_capacity", &self.sse_live_queue_capacity)
            .field("sse_log_queue_capacity", &self.sse_log_queue_capacity)
            .field("sse_cleanup_interval", &self.sse_cleanup_interval)
            .field("sse_session_ttl", &self.sse_session_ttl)
            .finish()
    }
}

#[cfg(feature = "http-server-volga")]
impl Default for HttpServer<server::DefaultClaims, server::VolgaEngine> {
    #[inline]
    fn default() -> Self {
        Self {
            url: ServiceUrl::default(),
            engine: Some(VolgaEngine::default()),
            sse_buffer_capacity: DEFAULT_SSE_BUFFER_CAPACITY,
            sse_live_queue_capacity: DEFAULT_SSE_LIVE_QUEUE_CAPACITY,
            sse_log_queue_capacity: DEFAULT_SSE_LOG_QUEUE_CAPACITY,
            sse_cleanup_interval: DEFAULT_SSE_CLEANUP_INTERVAL,
            sse_session_ttl: DEFAULT_SSE_SESSION_TTL,
            origin_policy: None,
            scope_gate: Default::default(),
            #[cfg(feature = "server-oauth")]
            oauth: None,
            receiver: HttpReceiver::new(),
            sender: HttpSender::new(),
            _claims: std::marker::PhantomData,
        }
    }
}

#[cfg(feature = "http-client")]
impl Default for HttpClient {
    #[inline]
    fn default() -> Self {
        Self {
            url: ServiceUrl::default(),
            access_token: None,
            #[cfg(not(feature = "legacy-spec"))]
            peer_mode: Default::default(),
            #[cfg(all(not(feature = "legacy-spec"), feature = "http-client"))]
            param_headers: Default::default(),
            #[cfg(feature = "client-oauth")]
            oauth: None,
            #[cfg(feature = "client-tls")]
            tls_config: None,
            receiver: HttpReceiver::new(),
            sender: HttpSender::new(),
        }
    }
}

#[cfg(feature = "http-client")]
impl std::fmt::Debug for HttpClient {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClient")
            .field("url", &self.url)
            .finish()
    }
}

impl ServiceUrl {
    /// Assembles `proto://addr` followed by `endpoint`.
    pub(crate) fn new(proto: HttpProto, addr: &str, endpoint: &str) -> Self {
        let url = format!("{proto}://{addr}{endpoint}");
        let start = url.len() - addr.len() - endpoint.len();
        Self {
            url,
            proto,
            addr: start..start + addr.len(),
            addr_pinned: false,
        }
    }

    /// The whole URL.
    #[inline]
    pub(crate) fn as_str(&self) -> &str {
        &self.url
    }

    /// The address: host and port.
    #[inline]
    pub(crate) fn addr(&self) -> &str {
        &self.url[self.addr.clone()]
    }

    /// The endpoint path.
    #[inline]
    pub(crate) fn endpoint(&self) -> &str {
        &self.url[self.addr.end..]
    }

    /// Replaces the address, unless a listener's address is pinned.
    pub(crate) fn set_addr(&mut self, addr: &str) {
        if !self.addr_pinned {
            *self = Self::new(self.proto, addr, self.endpoint());
        }
    }

    /// Replaces the endpoint.
    pub(crate) fn set_endpoint(&mut self, endpoint: &str) {
        *self = Self {
            addr_pinned: self.addr_pinned,
            ..Self::new(self.proto, self.addr(), endpoint)
        };
    }

    /// Switches the scheme to `https`.
    #[cfg(any(feature = "server-tls", feature = "client-tls"))]
    pub(crate) fn set_https(&mut self) {
        *self = Self {
            addr_pinned: self.addr_pinned,
            ..Self::new(HttpProto::Https, self.addr(), self.endpoint())
        };
    }

    /// Sets the address of a listener the server was handed, which no later
    /// [`set_addr`](Self::set_addr) replaces.
    #[cfg(feature = "http-server-volga")]
    pub(crate) fn pin_addr(&mut self, addr: &str) {
        *self = Self {
            addr_pinned: true,
            ..Self::new(self.proto, addr, self.endpoint())
        };
    }

    /// Lets [`set_addr`](Self::set_addr) replace the address again.
    #[cfg(feature = "http-server")]
    pub(crate) fn unpin_addr(&mut self) {
        self.addr_pinned = false;
    }
}

impl Display for HttpProto {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self {
            HttpProto::Http => f.write_str("http"),
            #[cfg(any(feature = "server-tls", feature = "client-tls"))]
            HttpProto::Https => f.write_str("https"),
        }
    }
}

impl Default for ServiceUrl {
    #[inline]
    fn default() -> Self {
        Self::new(HttpProto::Http, DEFAULT_ADDR, DEFAULT_MCP_ENDPOINT)
    }
}

impl Display for ServiceUrl {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.url)
    }
}

impl From<&str> for ServiceUrl {
    #[inline]
    fn from(url: &str) -> Self {
        let mut parts = MemChr::split(url, b'/');
        let addr = parts.nth(0).unwrap_or(DEFAULT_ADDR);
        let endpoint = parts.nth(1).unwrap_or(DEFAULT_MCP_ENDPOINT);
        Self::new(HttpProto::Http, addr, endpoint)
    }
}

impl Clone for HttpSender {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            rx: None,
        }
    }
}

impl HttpSender {
    /// Creates the HTTP transport sender and the receiving end of its channel
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::channel(100);
        Self { tx, rx: Some(rx) }
    }
}

impl HttpReceiver {
    /// Creates the HTTP transport receiver and the sending end of its channel
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::channel(100);
        Self { tx, rx }
    }
}

#[cfg(feature = "http-server")]
impl<E> HttpServer<crate::auth::DefaultClaims, E>
where
    E: HttpEngine,
{
    /// Creates a server bound to `addr` with the endpoint `/mcp`, served by `engine`.
    ///
    /// For an engine other than Volga's. The server reads `DefaultClaims`; another claims
    /// type comes with [`with_engine`](HttpServer::with_engine) on an existing server.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::transport::{HttpServer, http::VolgaEngine};
    ///
    /// let server = HttpServer::from_engine("127.0.0.1:3000", VolgaEngine::default());
    /// # }
    /// ```
    pub fn from_engine(addr: impl AsRef<str>, engine: E) -> Self {
        let url = ServiceUrl::new(HttpProto::Http, addr.as_ref(), DEFAULT_MCP_ENDPOINT);
        Self {
            url,
            engine: Some(engine),
            sse_buffer_capacity: DEFAULT_SSE_BUFFER_CAPACITY,
            sse_live_queue_capacity: DEFAULT_SSE_LIVE_QUEUE_CAPACITY,
            sse_log_queue_capacity: DEFAULT_SSE_LOG_QUEUE_CAPACITY,
            sse_cleanup_interval: DEFAULT_SSE_CLEANUP_INTERVAL,
            sse_session_ttl: DEFAULT_SSE_SESSION_TTL,
            origin_policy: None,
            scope_gate: Default::default(),
            #[cfg(feature = "server-oauth")]
            oauth: None,
            receiver: HttpReceiver::new(),
            sender: HttpSender::new(),
            _claims: std::marker::PhantomData,
        }
    }
}

#[cfg(feature = "http-server")]
impl<C, E> HttpServer<C, E>
where
    E: HttpEngine,
{
    /// Binds this server to an address and port.
    ///
    /// The address takes the grammar `TcpListener::bind` takes: an IPv4 or
    /// IPv6 socket address literal, or a host name and a port. A name is
    /// resolved when the server starts, and an address that cannot be
    /// understood or resolved fails the start rather than being replaced by
    /// a different one.
    ///
    /// Binding to loopback also turns on `Origin` / `Host` checking, since
    /// that is the case the spec makes it a MUST for -- see
    /// [`with_allowed_origins`](Self::with_allowed_origins) for the rest.
    /// A name that happens to resolve to loopback is not read as loopback
    /// here: that would take a resolver, and this is decided before the
    /// server starts. Write `127.0.0.1` or `localhost` to get the check.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http.bind("[::1]:3000")));
    /// # }
    /// ```
    pub fn bind(mut self, addr: impl AsRef<str>) -> Self {
        self.url.set_addr(addr.as_ref());
        self
    }

    /// Sets the path the server answers MCP requests on.
    ///
    /// Default: `/mcp`.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_endpoint("/api/mcp")));
    /// # }
    /// ```
    pub fn with_endpoint(mut self, prefix: impl AsRef<str>) -> Self {
        self.url.set_endpoint(prefix.as_ref());
        self
    }

    /// Names the hosts this server answers to, in addition to the loopback
    /// ones, and turns on `Origin` / `Host` checking if the bind address did
    /// not already.
    ///
    /// # Why this exists
    ///
    /// A server on loopback is reachable by any page the browser loads: point
    /// `evil.example.com` at `127.0.0.1` and the browser will connect. The
    /// request is genuinely local; what gives the attack away is the name it
    /// was addressed by. The spec therefore requires local servers to validate
    /// these headers and answer `403 Forbidden` when they do not check out.
    ///
    /// # The default needs no call
    ///
    /// Bound to loopback, a server already accepts only loopback names --
    /// `localhost`, anything in `127.0.0.0/8`, `[::1]` -- on any port. Bound to
    /// anything else it accepts everything, because the names a deployment is
    /// legitimately reached by are not knowable from here: behind a proxy the
    /// `Host` is whatever that proxy forwards. This method is how such a
    /// deployment states them.
    ///
    /// # What an entry means
    ///
    /// Write the whole origin -- `https://app.example.com` -- and the `Origin`
    /// has to match all of it: scheme, host and port, with a missing port
    /// meaning the scheme's default. That is what an origin is, and it is the
    /// form to prefer: a bare host trusts everything served under that name,
    /// including whatever sits on another port.
    ///
    /// A bare host -- `app.example.com` -- says nothing about scheme or port and
    /// so holds neither against the request, narrowed to one port if the entry
    /// names one (`app.example.com:8443`).
    ///
    /// `Host` is matched by hostname against every entry either way: it says
    /// where the request landed rather than who sent it, carries no scheme, and
    /// behind a proxy its port is the proxy's business. Matching is
    /// case-insensitive throughout, loopback is always accepted, and a request
    /// carrying neither header is not from a browser and is left alone -- there
    /// is no rebinding without a name.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .bind("0.0.0.0:3000")
    ///         .with_allowed_origins(["https://mcp.example.com", "https://app.example.com"])));
    /// # }
    /// ```
    pub fn with_allowed_origins<I, S>(mut self, hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let hosts = hosts
            .into_iter()
            .map(|h| Box::from(h.as_ref()))
            .collect::<Vec<Box<str>>>();
        self.origin_policy = Some(core::origin::OriginPolicy::Allowlist(hosts.into()));
        self
    }

    /// Answers to any `Origin` and `Host`, turning off the DNS-rebinding gate.
    ///
    /// Only meaningful on a loopback bind, where the gate is on by default.
    /// Reach for this when something in front of the server already validates
    /// the name -- not to quiet a rejection whose cause has not been read,
    /// since that rejection is the protection working.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// // A tunnel terminates the browser-facing name and forwards here.
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http.allow_any_origin()));
    /// # }
    /// ```
    pub fn allow_any_origin(mut self) -> Self {
        self.origin_policy = Some(core::origin::OriginPolicy::Any);
        self
    }

    /// Replaces the engine that serves the server with `engine`.
    ///
    /// The address, endpoint, SSE settings, origin policy and OAuth metadata carry over.
    /// What was configured on the old engine - auth, TLS, a listener - does not: the new
    /// engine starts with its own defaults.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::transport::{HttpServer, http::VolgaEngine};
    ///
    /// let server = HttpServer::new("127.0.0.1:3000")
    ///     .with_engine(VolgaEngine::default());
    /// # }
    /// ```
    pub fn with_engine<E2>(self, engine: E2) -> HttpServer<C, E2>
    where
        E2: HttpEngine,
    {
        // A listener stays with the engine it was handed to; the new engine
        // binds its address, and `bind` may change it again.
        let mut url = self.url;
        url.unpin_addr();
        HttpServer {
            url,
            engine: Some(engine),
            sse_buffer_capacity: self.sse_buffer_capacity,
            sse_live_queue_capacity: self.sse_live_queue_capacity,
            sse_log_queue_capacity: self.sse_log_queue_capacity,
            sse_cleanup_interval: self.sse_cleanup_interval,
            sse_session_ttl: self.sse_session_ttl,
            // Carried across the swap: the DNS-rebinding gate is a property of
            // the deployment, not of which engine serves it.
            origin_policy: self.origin_policy,
            scope_gate: self.scope_gate,
            #[cfg(feature = "server-oauth")]
            oauth: self.oauth,
            sender: self.sender,
            receiver: self.receiver,
            _claims: std::marker::PhantomData,
        }
    }

    /// Sets how many events each SSE stream keeps for a client that reconnects with
    /// `Last-Event-ID`.
    ///
    /// Events older than that are not replayed. `0` keeps none.
    ///
    /// Default: `64`.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_sse_buffer(256)));
    /// # }
    /// ```
    pub fn with_sse_buffer(mut self, capacity: usize) -> Self {
        self.sse_buffer_capacity = capacity;
        self
    }

    /// Sets how many events may wait to be written to one live SSE connection.
    ///
    /// When the queue fills, the connection is closed; the client reconnects and gets the
    /// events it missed from the buffer set with [`with_sse_buffer`](Self::with_sse_buffer).
    ///
    /// Default: `256`.
    ///
    /// # Panics
    /// if `capacity` is `0`.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_sse_live_queue(512)));
    /// # }
    /// ```
    pub fn with_sse_live_queue(mut self, capacity: usize) -> Self {
        assert!(
            capacity > 0,
            "SSE live queue capacity must be greater than 0"
        );
        self.sse_live_queue_capacity = capacity;
        self
    }

    /// Sets how many log notifications may wait to be written to one live SSE connection.
    ///
    /// When the queue fills, further log notifications are dropped; they are not replayed.
    ///
    /// Default: `256`.
    ///
    /// # Panics
    /// if `capacity` is `0`.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_sse_log_queue(128)));
    /// # }
    /// ```
    pub fn with_sse_log_queue(mut self, capacity: usize) -> Self {
        assert!(
            capacity > 0,
            "SSE log queue capacity must be greater than 0"
        );
        self.sse_log_queue_capacity = capacity;
        self
    }

    /// Sets how often the server looks for disconnected SSE sessions past their TTL and drops
    /// them.
    ///
    /// Default: 300 seconds.
    ///
    /// # Panics
    /// if `interval` is zero.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    /// use std::time::Duration;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_sse_cleanup_interval(Duration::from_secs(60))));
    /// # }
    /// ```
    pub fn with_sse_cleanup_interval(mut self, interval: Duration) -> Self {
        assert!(
            !interval.is_zero(),
            "SSE cleanup interval must be greater than 0"
        );
        self.sse_cleanup_interval = interval;
        self
    }

    /// Sets how long a disconnected SSE session is kept for its client to reconnect to.
    ///
    /// A session dropped after that cannot be resumed, and its events are gone.
    ///
    /// Default: 1800 seconds.
    ///
    /// # Panics
    /// if `ttl` is zero.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    /// use std::time::Duration;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_sse_session_ttl(Duration::from_secs(7200))));
    /// # }
    /// ```
    pub fn with_sse_session_ttl(mut self, ttl: Duration) -> Self {
        assert!(!ttl.is_zero(), "SSE session TTL must be greater than 0");
        self.sse_session_ttl = ttl;
        self
    }

    /// Configures the OAuth Protected Resource Metadata document (RFC 9728) the server
    /// publishes, and names it in the `401` challenge.
    ///
    /// `config` takes the defaults and returns them changed. The resource identifier defaults
    /// to the server's own URL; behind a reverse proxy, set the public one with
    /// [`OAuthResourceOptions::with_resource`](core::oauth::OAuthResourceOptions::with_resource).
    /// A resource identifier that is not a valid URL fails the server's start.
    ///
    /// An engine other than Volga's serves the document through
    /// [`handlers::handle_oauth_metadata`] and [`handlers::handle_unauthorized`].
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_oauth_metadata(|oauth| oauth
    ///             .with_authorization_servers(["https://auth.example.com"])
    ///             .with_scopes(["mcp:tools"]))));
    /// # }
    /// ```
    #[cfg(feature = "server-oauth")]
    pub fn with_oauth_metadata<F>(mut self, config: F) -> Self
    where
        F: FnOnce(core::oauth::OAuthResourceOptions) -> core::oauth::OAuthResourceOptions,
    {
        self.oauth = Some(config(core::oauth::OAuthResourceOptions::default()));
        self
    }

    fn build_context_and_engine(&mut self) -> Result<(HttpContext, Receiver<Message>), Error> {
        // Resolve the OAuth resource once at startup: canonicalize the
        // identifier, pre-serialize the RFC 9728 document, pre-render the
        // challenge. A misconfigured resource URI fails server start.
        // Resolved from a clone, before any `self` state is consumed, so
        // a config failure leaves the transport untouched.
        #[cfg(feature = "server-oauth")]
        let oauth = self
            .oauth
            .clone()
            .map(|o| o.resolve(self.url.as_str()))
            .transpose()?;
        let Some(sender_rx) = self.sender.rx.take() else {
            return Err(Error::new(
                ErrorCode::InternalError,
                "The HTTP writer is already in use",
            ));
        };
        let pending = std::sync::Arc::new(dashmap::DashMap::new());
        let sse_registry = std::sync::Arc::new(crate::shared::SseSessionRegistry::new(
            self.sse_buffer_capacity,
        ));
        let ctx = HttpContext {
            addr: self.url.addr().into(),
            endpoint: self.url.endpoint().into(),
            pending,
            sse_registry,
            inbound_tx: self.receiver.tx.clone(),
            sse_live_queue_capacity: self.sse_live_queue_capacity,
            sse_log_queue_capacity: self.sse_log_queue_capacity,
            origin_policy: self
                .origin_policy
                .clone()
                .unwrap_or_else(|| core::origin::OriginPolicy::for_addr(self.url.addr())),
            scope_gate: self.scope_gate.clone(),
            #[cfg(feature = "server-oauth")]
            oauth,
        };
        Ok((ctx, sender_rx))
    }
}

#[cfg(feature = "http-server-volga")]
impl HttpServer<server::DefaultClaims, VolgaEngine> {
    /// Creates a server bound to `addr` with the endpoint `/mcp`, served by the Volga engine.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    /// use neva::transport::HttpServer;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.set_http(HttpServer::new("127.0.0.1:3000")));
    /// ```
    pub fn new(addr: impl AsRef<str>) -> Self {
        let url = ServiceUrl::new(HttpProto::Http, addr.as_ref(), DEFAULT_MCP_ENDPOINT);
        Self {
            url,
            engine: Some(VolgaEngine::default()),
            sse_buffer_capacity: DEFAULT_SSE_BUFFER_CAPACITY,
            sse_live_queue_capacity: DEFAULT_SSE_LIVE_QUEUE_CAPACITY,
            sse_log_queue_capacity: DEFAULT_SSE_LOG_QUEUE_CAPACITY,
            sse_cleanup_interval: DEFAULT_SSE_CLEANUP_INTERVAL,
            sse_session_ttl: DEFAULT_SSE_SESSION_TTL,
            origin_policy: None,
            scope_gate: Default::default(),
            #[cfg(feature = "server-oauth")]
            oauth: None,
            receiver: HttpReceiver::new(),
            sender: HttpSender::new(),
            _claims: std::marker::PhantomData,
        }
    }

    /// Turns on bearer-token authentication, configured by `config` (Volga engine).
    ///
    /// `config` takes the defaults and returns them changed. A request without a valid token
    /// is answered with `401 Unauthorized`. With an OAuth issuer configured and no
    /// [`with_oauth_metadata`](Self::with_oauth_metadata), the server publishes metadata
    /// naming that issuer.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_auth(|auth| auth
    ///             .set_decoding_key(b"a-secret-of-at-least-32-bytes!!!")
    ///             .with_aud(["my-mcp-server"]))));
    /// ```
    pub fn with_auth<F>(mut self, config: F) -> Self
    where
        F: FnOnce(server::AuthConfig) -> server::AuthConfig,
    {
        let auth = config(server::AuthConfig::default());
        // Default-flow glue: when OAuth issuer mode is on and no
        // Protected Resource Metadata was configured explicitly, derive
        // the document from that issuer -- the well-known route and the
        // 401 challenge then work out of the box. An explicit
        // `with_oauth_metadata` (before or after this call) wins.
        #[cfg(feature = "server-oauth")]
        if self.oauth.is_none()
            && let Some(issuer) = auth.oauth_issuer()
        {
            self.oauth = Some(
                core::oauth::OAuthResourceOptions::default().with_authorization_servers([issuer]),
            );
        }
        let engine = self
            .engine
            .as_mut()
            .expect("HttpServer::with_auth called after start()");
        engine.auth = Some(auth);
        self
    }

    /// Turns on TLS, configured by `config` (Volga engine), and makes the server's URL
    /// `https`.
    ///
    /// `config` takes the defaults and returns them changed.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_tls(|tls| tls
    ///             .with_cert_path("certs/cert.pem")
    ///             .with_key_path("certs/key.pem"))));
    /// ```
    #[cfg(feature = "server-tls")]
    pub fn with_tls<F>(mut self, config: F) -> Self
    where
        F: FnOnce(TlsConfig) -> TlsConfig,
    {
        let engine = self
            .engine
            .as_mut()
            .expect("HttpServer::with_tls called after start()");
        engine.tls = Some(config(Default::default()));
        self.url.set_https();
        self
    }

    /// Runs this server on a socket the caller already bound, instead of
    /// binding the [`bind`](Self::bind) address when the server starts.
    ///
    /// This is how a server gets a port from the OS (`127.0.0.1:0`) and learns
    /// which one before it starts, or takes a socket bound before dropping
    /// privileges or inherited from systemd socket activation.
    ///
    /// The listener's address is the server's address, whether `bind` is
    /// called before or after: the URL in the startup banner and in the
    /// manifest, the OAuth resource it defaults to, and whether `Origin` /
    /// `Host` checking is on by default all follow it. Like
    /// [`with_auth`](Self::with_auth), the
    /// listener is the engine's: [`with_engine`](Self::with_engine) does not
    /// carry it over, and `bind` can set the address again after it.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    /// use std::net::TcpListener;
    ///
    /// # fn main() -> std::io::Result<()> {
    /// let listener = TcpListener::bind("127.0.0.1:0")?;
    /// let addr = listener.local_addr()?;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http.with_listener(listener)));
    /// // a client can now be pointed at `addr`
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_listener(mut self, listener: std::net::TcpListener) -> Self {
        // Fails only for a descriptor that is not a bound socket; the bind
        // address then stands.
        if let Ok(addr) = listener.local_addr() {
            self.url.pin_addr(&addr.to_string());
        }
        // The engine is there until `start` takes it, and nothing configures
        // a server after that.
        if let Some(engine) = self.engine.as_mut() {
            engine.listener = Some(listener);
        }
        self
    }
}

#[cfg(feature = "http-client")]
impl HttpClient {
    /// Points this client at the server's address and port.
    ///
    /// This is the authority half of the URL the client calls, not a socket
    /// it listens on, so it is written the way a URL writes one: an IPv6
    /// literal is bracketed (`[::1]:3000`).
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http.bind("127.0.0.1:3000")));
    /// ```
    pub fn bind(mut self, addr: impl AsRef<str>) -> Self {
        self.url.set_addr(addr.as_ref());
        self
    }

    /// Sets the path the client sends MCP requests to.
    ///
    /// Default: `/mcp`.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http.with_endpoint("/api/mcp")));
    /// ```
    pub fn with_endpoint(mut self, prefix: impl AsRef<str>) -> Self {
        self.url.set_endpoint(prefix.as_ref());
        self
    }

    /// Turns on TLS, configured by `config`, and makes the URL the client calls `https`.
    ///
    /// `config` takes the defaults - the system's root certificates, no client certificate,
    /// certificates verified - and returns them changed. A certificate file that cannot be
    /// read fails [`Client::connect`](crate::Client::connect).
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .with_tls(|tls| tls.with_ca("certs/ca.pem"))));
    /// ```
    #[cfg(feature = "client-tls")]
    pub fn with_tls<F>(mut self, config: F) -> Self
    where
        F: FnOnce(McpClientTlsConfig) -> McpClientTlsConfig,
    {
        self.tls_config = Some(config(Default::default()));
        self.url.set_https();
        self
    }

    /// Hands the `x-mcp-header` registry to this transport, so a `tools/call`
    /// can mirror the designated arguments into `Mcp-Param-*` headers.
    ///
    /// Takes `&mut self` rather than building a new transport: the client
    /// applies this to the transport it still owns, so that a `connect` whose
    /// `start` failed leaves one behind to retry with -- see
    /// `McpOptions::start_transport`. Plain assignment, so re-applying it on
    /// the next attempt replaces the registry rather than layering one on
    /// another.
    #[cfg(all(not(feature = "legacy-spec"), feature = "http-client"))]
    pub(crate) fn set_param_headers(&mut self, registry: crate::shared::param_headers::Registry) {
        self.param_headers = registry;
    }

    /// Hands the dual-mode protocol switch to this transport (set by
    /// `McpOptions::start_transport`) so per-request headers follow the
    /// negotiated protocol generation.
    ///
    /// `&mut self` and plain assignment for the same reason as
    /// [`set_param_headers`](Self::set_param_headers).
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn set_peer_mode(&mut self, peer_mode: crate::shared::PeerMode) {
        self.peer_mode = peer_mode;
    }

    /// Sets the bearer token sent in the `Authorization` header of every request.
    ///
    /// Default: none. An OAuth configuration set with `with_oauth` takes precedence.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http.with_auth("my-access-token")));
    /// ```
    pub fn with_auth(mut self, access_token: impl Into<String>) -> Self {
        self.access_token = Some(access_token.into().into_bytes().into_boxed_slice());
        self
    }

    /// Enables automatic OAuth 2.1 authorization: on a `401` challenge
    /// the client discovers the server's authorization requirements,
    /// registers itself when needed, runs the authorization-code + PKCE
    /// flow and attaches the obtained token to every request.
    ///
    /// Takes precedence over a static [`with_auth`](Self::with_auth)
    /// token.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let mut client = Client::new()
    ///     .with_options(|opt| opt
    ///         .with_http(|http| http
    ///             .with_oauth(|oauth| oauth.with_scopes(["mcp:tools"]))
    ///         )
    ///     );
    /// ```
    #[cfg(feature = "client-oauth")]
    pub fn with_oauth<F>(mut self, config: F) -> Self
    where
        F: FnOnce(client::oauth::OAuthClientConfig) -> client::oauth::OAuthClientConfig,
    {
        self.oauth = Some(config(client::oauth::OAuthClientConfig::default()));
        self
    }

    /// Everything the connection task needs, taken out of this transport.
    ///
    /// Nothing is taken until every step that can be refused has succeeded, so
    /// a transport that failed to start is the transport it was before it
    /// tried -- which is what the client's retry rests on
    /// (<https://github.com/RomanEmreis/neva/issues/131>). Taking a piece at a
    /// time, as this did, meant a rejected OAuth configuration or an
    /// unreadable certificate left the transport half-emptied: the retry then
    /// failed somewhere else, and said something else.
    fn runtime(&mut self) -> Result<ClientRuntimeContext, Error> {
        // Both of these are refusals about configuration, and both are decided
        // without touching it: `check` hands back what it made of the server
        // URL, and building the TLS secrets borrows the paths it reads.
        #[cfg(feature = "client-oauth")]
        let resource = self
            .oauth
            .as_ref()
            .map(|config| client::oauth::OAuthSession::check(config, self.url.as_str()))
            .transpose()?;

        #[cfg(feature = "client-tls")]
        let tls_config = self
            .tls_config
            .as_ref()
            .map(|tls| tls.build())
            .transpose()?;

        // The writer is the one piece that cannot be rebuilt, so this is where
        // a second `start` is refused -- and refusing it here costs nothing,
        // because everything above only borrowed.
        let Some(sender_rx) = self.sender.rx.take() else {
            return Err(Error::new(
                ErrorCode::InternalError,
                "The HTTP writer is already in use",
            ));
        };

        // Past here nothing fails, so what is taken is taken for good. The two
        // halves of the session were read off the same `Option`, so they are
        // both present or both absent.
        #[cfg(feature = "client-oauth")]
        let oauth = self.oauth.take().zip(resource).map(|(config, resource)| {
            std::sync::Arc::new(client::oauth::OAuthSession::from_resource(config, resource))
        });

        Ok(ClientRuntimeContext {
            url: self.url.clone(),
            tx: self.receiver.tx.clone(),
            rx: sender_rx,
            access_token: self.access_token.take(),
            #[cfg(not(feature = "legacy-spec"))]
            peer_mode: self.peer_mode.clone(),
            #[cfg(all(not(feature = "legacy-spec"), feature = "http-client"))]
            param_headers: self.param_headers.clone(),
            #[cfg(feature = "client-oauth")]
            oauth,
            #[cfg(feature = "client-tls")]
            tls_config,
        })
    }
}

impl TransportSender for HttpSender {
    async fn send(&self, msg: Message) -> Result<(), Error> {
        self.tx
            .send(msg)
            .map_err(|err| Error::new(ErrorCode::InternalError, err))
            .await
    }
}

impl TransportReceiver for HttpReceiver {
    async fn recv(&mut self) -> Result<Message, Error> {
        self.rx.recv().await.unwrap_or_else(|| {
            Err(Error::new(
                ErrorCode::InvalidRequest,
                "Unexpected end of stream",
            ))
        })
    }
}

#[cfg(feature = "http-server")]
impl<C, E> Transport for HttpServer<C, E>
where
    C: Send + 'static,
    E: HttpEngine,
{
    type Sender = HttpSender;
    type Receiver = HttpReceiver;

    fn start(&mut self) -> Result<TransportHandle, Error> {
        let token = CancellationToken::new();
        // Nothing was started, so there is nothing to drain and nothing for
        // the receive loop to break out of: `App::run` reports this and
        // returns. It used to be handed an already-cancelled token instead,
        // which got to the same place by running a loop with nothing in it.
        let (ctx, sender_rx) = self.build_context_and_engine()?;

        // Take the engine out of the Option so we can move it into the
        // spawned task. start() must only be called once per HttpServer
        // -- the App's run loop owns the HttpServer instance and calls
        // start() exactly once.
        let engine = self
            .engine
            .take()
            .expect("HttpServer::start called twice or after engine was moved");

        let pending = ctx.pending.clone();
        let scope_gate = ctx.scope_gate.clone();
        let sse_registry = ctx.sse_registry.clone();
        let cleanup_registry = ctx.sse_registry.clone();
        let cleanup_interval = self.sse_cleanup_interval;
        let session_ttl = self.sse_session_ttl;
        let engine_token = token.clone();
        // Everything this transport runs sits behind one drain signal, held
        // until the last of it is done: the pump, which carries an outbound
        // message from the App's channel to the SSE session or the pending
        // request waiting for it and keeps draining after cancellation, and
        // the engine, which is what writes those bytes onto the socket. A
        // signal raised on the pump alone would say "queued" and mean
        // "written".
        let (guard, mut drained) = DrainSignal::new();

        let transport = tokio::spawn(async move {
            let _drained = guard;
            tokio::join!(
                core::dispatch::dispatch(pending, sse_registry, sender_rx, engine_token.clone()),
                core::cleanup::cleanup_stale_sessions(
                    cleanup_registry,
                    cleanup_interval,
                    session_ttl,
                    engine_token.clone(),
                ),
                async {
                    // Not a request in before the scope gate can judge it,
                    // which is once `App::run` has built the runtime: let
                    // past it unchecked, a refusal for want of scope would
                    // come from the dispatch, too late to be the `403` a
                    // streamed reply or a batch steps up on.
                    tokio::select! {
                        biased;
                        _ = engine_token.cancelled() => return,
                        _ = scope_gate.bound() => {}
                    }
                    if let Err(err) = engine.run(ctx, engine_token.clone()).await {
                        // The engine never starting is the whole server not
                        // starting -- most often the bind address, which the
                        // engine reports rather than quietly listening
                        // somewhere else, or an auth configuration it refuses.
                        // Said on stderr when there is no subscriber to say it
                        // to, as `App::run_blocking` does for a runtime that
                        // fails to build: a server that exits without a word
                        // looks like a hang.
                        crate::shared::diagnostic!(ERROR, "HTTP engine error: {err:#}");
                        engine_token.cancel();
                    }
                }
            );
        });
        // One task holds all of it, so one abort ends all of it if the
        // shutdown budget runs out.
        drained.abort_on_timeout(transport.abort_handle());

        Ok(TransportHandle::new(token, drained))
    }

    #[inline]
    fn split(self) -> (Self::Sender, Self::Receiver) {
        (self.sender, self.receiver)
    }
}

#[cfg(feature = "http-server")]
impl<C, E> core::engine::HttpTransport for HttpServer<C, E>
where
    C: Send + 'static,
    E: HttpEngine,
{
    fn start(&mut self) -> Result<TransportHandle, Error> {
        <Self as Transport>::start(self)
    }

    fn split_into_proto(self: Box<Self>) -> (HttpSender, HttpReceiver) {
        let s = *self;
        Transport::split(s)
    }

    fn url_label(&self) -> String {
        self.url.as_str().to_owned()
    }

    fn scope_gate(&self) -> core::auth::ScopeGate {
        self.scope_gate.clone()
    }

    #[cfg(feature = "server-oauth")]
    fn declare_scopes(&mut self, scopes: Vec<String>) {
        self.oauth = self
            .oauth
            .take()
            .map(|oauth| oauth.with_declared_scopes(scopes));
    }
}

#[cfg(feature = "http-client")]
impl Transport for HttpClient {
    type Sender = HttpSender;
    type Receiver = HttpReceiver;

    fn start(&mut self) -> Result<TransportHandle, Error> {
        let token = CancellationToken::new();
        // A transport that could not be prepared is not a transport that
        // started. This used to answer `Ok` with a handle to nothing, so a
        // rejected OAuth configuration or an unreadable certificate was logged
        // here and then reported to the caller, a request timeout later, as
        // the handshake not being answered.
        let runtime = self.runtime()?;
        tokio::spawn(client::connect(runtime, token.clone()));

        // A client's outbound messages are written by the connection task,
        // which owns its own teardown; there is no shutdown drain on this side
        // to join.
        Ok(TransportHandle::detached(token))
    }

    fn split(self) -> (Self::Sender, Self::Receiver) {
        (self.sender, self.receiver)
    }
}

#[cfg(all(test, feature = "http-server"))]
mod engine_smoke_tests {
    use super::*;
    use crate::error::Error;
    use crate::transport::Transport;
    use crate::transport::http::core::{
        context::HttpContext,
        engine::HttpEngine,
        types::{HttpRequest, HttpResponse},
    };
    use crate::types::Message;
    use std::future::Future;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[derive(Default)]
    struct MockEngine {
        started: Arc<AtomicBool>,
        exited: Arc<AtomicBool>,
    }

    impl HttpEngine for MockEngine {
        type Request = HttpRequest;
        type Response = HttpResponse;
        type SseEvent = ();

        async fn adapt_request(req: Self::Request) -> Result<HttpRequest, Error> {
            Ok(req)
        }

        fn adapt_response(resp: HttpResponse) -> Self::Response {
            resp
        }

        fn tracked_event(_id: EventId, _msg: &Message) -> Self::SseEvent {}
        fn ephemeral_event(_msg: &Message) -> Self::SseEvent {}

        fn run(
            self,
            _ctx: HttpContext,
            token: CancellationToken,
        ) -> impl Future<Output = Result<(), Error>> + Send {
            let started = self.started;
            let exited = self.exited;
            async move {
                started.store(true, Ordering::SeqCst);
                token.cancelled().await;
                exited.store(true, Ordering::SeqCst);
                Ok(())
            }
        }
    }

    /// What `App::run` does once its runtime is built, and what the engine
    /// waits on before it takes a request.
    fn bind_gate<C, E: HttpEngine>(server: &HttpServer<C, E>) {
        server
            .scope_gate
            .bind(crate::app::options::McpOptions::default().into_runtime());
    }

    /// The engine takes no request before the scope gate can judge it: one
    /// let in earlier would get past the gate unchecked.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_engine_waits_for_the_scope_gate() {
        let started = Arc::new(AtomicBool::new(false));
        let engine = MockEngine {
            started: started.clone(),
            exited: Default::default(),
        };
        let mut server = HttpServer::from_engine("127.0.0.1:0", engine);
        let handle = <HttpServer<_, _> as Transport>::start(&mut server).unwrap();

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !started.load(Ordering::SeqCst),
            "the engine ran before the gate was bound"
        );

        bind_gate(&server);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !started.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the engine runs once the gate is bound");

        handle.token.cancel();
    }

    /// A transport stopped while it waits on the gate does not wait on: it
    /// never ran its engine, and drains.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_transport_stopped_before_the_gate_is_bound_drains() {
        let started = Arc::new(AtomicBool::new(false));
        let engine = MockEngine {
            started: started.clone(),
            exited: Default::default(),
        };
        let mut server = HttpServer::from_engine("127.0.0.1:0", engine);
        let handle = <HttpServer<_, _> as Transport>::start(&mut server).unwrap();

        handle.token.cancel();

        assert!(handle.drained.wait_or_abort(Duration::from_secs(5)).await);
        assert!(!started.load(Ordering::SeqCst));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn engine_run_is_invoked_and_cancellation_propagates() {
        let started = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let engine = MockEngine {
            started: started.clone(),
            exited: exited.clone(),
        };
        let mut server = HttpServer::from_engine("127.0.0.1:0", engine);
        bind_gate(&server);
        let handle = <HttpServer<_, _> as Transport>::start(&mut server).unwrap();

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(started.load(Ordering::SeqCst), "engine.run was not invoked");

        handle.token.cancel();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            exited.load(Ordering::SeqCst),
            "engine did not exit on cancellation"
        );
    }

    /// A mock engine that hands the test the context it was started with.
    /// The pending map in it is where the pump routes an outbound response, so
    /// it is how a test sees the pump do its work.
    struct CapturingEngine {
        ctx: Arc<std::sync::Mutex<Option<HttpContext>>>,
    }

    impl HttpEngine for CapturingEngine {
        type Request = HttpRequest;
        type Response = HttpResponse;
        type SseEvent = ();

        async fn adapt_request(req: Self::Request) -> Result<HttpRequest, Error> {
            Ok(req)
        }

        fn adapt_response(resp: HttpResponse) -> Self::Response {
            resp
        }

        fn tracked_event(_id: EventId, _msg: &Message) -> Self::SseEvent {}
        fn ephemeral_event(_msg: &Message) -> Self::SseEvent {}

        async fn run(self, ctx: HttpContext, token: CancellationToken) -> Result<(), Error> {
            if let Ok(mut slot) = self.ctx.lock() {
                *slot = Some(ctx);
            }
            token.cancelled().await;
            Ok(())
        }
    }

    /// Waits for the engine to have been handed its context.
    async fn captured(slot: &Arc<std::sync::Mutex<Option<HttpContext>>>) -> HttpContext {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(ctx) = slot.lock().ok().and_then(|slot| slot.clone()) {
                    return ctx;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the engine must have been started")
    }

    /// One response, queued and waiting for the pump.
    fn queued_response(
        pending: &crate::transport::http::core::context::RequestMap,
    ) -> (Message, tokio::sync::oneshot::Receiver<Message>) {
        let id = crate::types::RequestId::Number(1);
        let (tx, rx) = tokio::sync::oneshot::channel();
        pending.insert(id.clone(), tx);
        (
            Message::Response(crate::types::Response::success(id, serde_json::json!({}))),
            rx,
        )
    }

    /// The pump routes what is already queued before it raises its drain
    /// signal. That ordering is the whole contract `App::run` joins on: the
    /// signal has to mean "written", not "told to stop".
    #[tokio::test(flavor = "multi_thread")]
    async fn the_pump_routes_what_was_queued_before_it_signals_drained() {
        let slot = Arc::new(std::sync::Mutex::new(None));
        let mut server =
            HttpServer::from_engine("127.0.0.1:0", CapturingEngine { ctx: slot.clone() });
        let sender = server.sender.clone();
        bind_gate(&server);

        let handle = <HttpServer<_, _> as Transport>::start(&mut server).unwrap();
        let ctx = captured(&slot).await;

        let (response, mut rx) = queued_response(&ctx.pending);
        sender
            .send(response)
            .await
            .expect("the outbound channel takes it");

        // Shutdown reaching the transport: stop taking new work, drain the
        // rest.
        handle.token.cancel();

        assert!(
            handle.drained.wait_or_abort(Duration::from_secs(5)).await,
            "the pump must raise its drain signal once it has run dry"
        );
        assert!(
            rx.try_recv().is_ok(),
            "a message queued before shutdown must have been routed by the \
             time the pump reports itself drained"
        );
    }

    /// The engine is inside the transport's drain signal, so it has to answer
    /// the token the `HttpEngine::run` contract hands it. A Volga server that
    /// ignored it would leave `App::run` sitting out the whole shutdown
    /// budget -- and the listener bound and serving behind it.
    #[cfg(feature = "http-server-volga")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_volga_engine_stops_on_the_transport_token() {
        let mut server = HttpServer::new("127.0.0.1:0");
        bind_gate(&server);
        let handle = <HttpServer<_, _> as Transport>::start(&mut server).unwrap();

        // Bound and serving before it is asked to stop, so this is a running
        // server going down rather than one that never came up.
        tokio::time::sleep(Duration::from_millis(200)).await;
        handle.token.cancel();

        assert!(
            handle.drained.wait_or_abort(Duration::from_secs(5)).await,
            "a cancelled transport must take its engine down with it"
        );
    }

    /// An engine that does not answer its token -- the contract `HttpEngine`
    /// states and the Volga engine now keeps -- must not be able to outlive
    /// the server that started it. The budget ends the wait, and the abort
    /// registered with the drain signal ends the task.
    #[cfg(all(feature = "server", not(feature = "legacy-spec")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_transport_that_will_not_stop_is_stopped_on_the_budget() {
        /// Flips its flag when the future holding it is dropped -- which, for
        /// a task nothing else can end, only happens on an abort.
        struct RunningFlag(Arc<AtomicBool>);

        impl Drop for RunningFlag {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }

        struct StuckEngine {
            running: Arc<AtomicBool>,
        }

        impl HttpEngine for StuckEngine {
            type Request = HttpRequest;
            type Response = HttpResponse;
            type SseEvent = ();

            async fn adapt_request(req: Self::Request) -> Result<HttpRequest, Error> {
                Ok(req)
            }

            fn adapt_response(resp: HttpResponse) -> Self::Response {
                resp
            }

            fn tracked_event(_id: EventId, _msg: &Message) -> Self::SseEvent {}
            fn ephemeral_event(_msg: &Message) -> Self::SseEvent {}

            async fn run(self, _ctx: HttpContext, _token: CancellationToken) -> Result<(), Error> {
                self.running.store(true, Ordering::SeqCst);
                let _flag = RunningFlag(self.running.clone());
                std::future::pending::<()>().await;
                Ok(())
            }
        }

        let running = Arc::new(AtomicBool::new(false));
        let server = HttpServer::from_engine(
            "127.0.0.1:0",
            StuckEngine {
                running: running.clone(),
            },
        );

        let (app, shutdown) = crate::App::new()
            .without_greeting()
            .with_shutdown_drain(Duration::from_millis(100))
            .with_options(|opts| opts.set_http(server))
            .with_shutdown();
        let server_task = tokio::spawn(app.run());

        tokio::time::timeout(Duration::from_secs(5), async {
            while !running.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the engine must have been started");

        shutdown.shutdown();

        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("run must return once the budget is spent")
            .expect("the server task panicked");

        tokio::time::timeout(Duration::from_secs(5), async {
            while running.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a transport the budget ran out on must be stopped, not left running");
    }

    /// `App::run` returns only once the transport has finished with what it
    /// was holding -- and, for a server with nothing queued, without paying
    /// any part of the drain budget for the privilege.
    #[cfg(feature = "server")]
    #[tokio::test(flavor = "multi_thread")]
    async fn run_returns_once_the_transport_has_written_what_was_queued() {
        let slot = Arc::new(std::sync::Mutex::new(None));
        let server = HttpServer::from_engine("127.0.0.1:0", CapturingEngine { ctx: slot.clone() });
        let sender = server.sender.clone();

        let (app, shutdown) = crate::App::new()
            .without_greeting()
            .with_options(|opts| opts.set_http(server))
            .with_shutdown();
        let server_task = tokio::spawn(app.run());
        let ctx = captured(&slot).await;

        // Queued the way a handler's result is: into the transport's outbound
        // channel, with nothing having pumped it yet.
        let (response, mut rx) = queued_response(&ctx.pending);
        sender
            .send(response)
            .await
            .expect("the outbound channel takes it");

        shutdown.shutdown();

        tokio::time::timeout(Duration::from_secs(1), server_task)
            .await
            .expect("run must return promptly, not sit out the drain budget")
            .expect("the server task panicked");

        assert!(
            rx.try_recv().is_ok(),
            "run returned before the transport wrote what was queued"
        );
    }

    #[cfg(feature = "server-oauth")]
    #[test]
    fn oauth_metadata_options_reach_the_engine_context() {
        let mut server = HttpServer::from_engine("127.0.0.1:3000", MockEngine::default())
            .with_oauth_metadata(|oauth| {
                oauth.with_authorization_servers(["https://auth.example.com"])
            });

        let (ctx, _rx) = server.build_context_and_engine().unwrap();

        assert_eq!(
            ctx.oauth_metadata_path(),
            Some("/.well-known/oauth-protected-resource/mcp")
        );
    }

    #[cfg(feature = "server-oauth")]
    #[test]
    fn invalid_oauth_resource_fails_server_start() {
        let mut server = HttpServer::from_engine("127.0.0.1:3000", MockEngine::default())
            .with_oauth_metadata(|oauth| oauth.with_resource("not a uri"));

        assert!(server.build_context_and_engine().is_err());
        // The config failure must not consume the HTTP writer -- it fires
        // before any transport state is taken.
        assert!(server.sender.rx.is_some());
    }

    #[cfg(all(feature = "http-server-volga", feature = "server-oauth"))]
    #[test]
    fn oauth_issuer_seeds_resource_metadata() {
        let mut server = HttpServer::new("127.0.0.1:3000").with_auth(|auth| {
            auth.with_oauth(|oauth| oauth.with_issuer("https://auth.example.com"))
        });

        let (ctx, _rx) = server.build_context_and_engine().unwrap();

        assert_eq!(
            ctx.oauth_metadata_path(),
            Some("/.well-known/oauth-protected-resource/mcp")
        );
        let resp = core::handlers::handle_oauth_metadata(&ctx);
        let doc: serde_json::Value = serde_json::from_slice(resp.body()).unwrap();
        assert_eq!(doc["authorization_servers"][0], "https://auth.example.com");
    }

    #[cfg(all(feature = "http-server-volga", feature = "server-oauth"))]
    #[test]
    fn explicit_metadata_wins_over_issuer_seeding() {
        let mut server = HttpServer::new("127.0.0.1:3000")
            .with_auth(|auth| {
                auth.with_oauth(|oauth| oauth.with_issuer("https://auth.example.com"))
            })
            .with_oauth_metadata(|oauth| {
                oauth.with_authorization_servers(["https://other.example.com"])
            });

        let (ctx, _rx) = server.build_context_and_engine().unwrap();

        let resp = core::handlers::handle_oauth_metadata(&ctx);
        let doc: serde_json::Value = serde_json::from_slice(resp.body()).unwrap();
        assert_eq!(doc["authorization_servers"][0], "https://other.example.com");
    }

    /// A server that could not be built did not start, and says so. It used to
    /// answer `Ok` with an already-cancelled token, which `App::run` handled by
    /// running a receive loop with nothing in it -- the same outcome, reached
    /// by pretending the transport was up. `App::run` reports the error.
    #[cfg(feature = "server-oauth")]
    #[test]
    fn an_invalid_oauth_resource_fails_startup() {
        let mut server = HttpServer::from_engine("127.0.0.1:3000", MockEngine::default())
            .with_oauth_metadata(|oauth| oauth.with_resource("not a uri"));

        let Err(err) = <HttpServer<_, _> as Transport>::start(&mut server) else {
            panic!("a server whose configuration was refused must not start");
        };
        assert!(
            err.to_string().contains("resource URI"),
            "`start` reports what building the server refused, got: {err}"
        );
    }

    /// A handed listener's address is the server's address, whatever `bind`
    /// said: the context, the `Origin` / `Host` default and the label all
    /// follow it (#159).
    #[cfg(feature = "http-server-volga")]
    #[test]
    fn a_handed_listener_is_the_address() {
        type Configure =
            fn(std::net::TcpListener) -> HttpServer<server::DefaultClaims, VolgaEngine>;
        let orders: [(&str, Configure); 2] = [
            ("bind first", |listener| {
                HttpServer::default()
                    .bind("0.0.0.0:3000")
                    .with_listener(listener)
            }),
            // A wildcard bound after a loopback listener would otherwise turn
            // the `Origin` / `Host` check off for a server on loopback.
            ("bind last", |listener| {
                HttpServer::default()
                    .with_listener(listener)
                    .bind("0.0.0.0:3000")
            }),
        ];

        for (order, configure) in orders {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let mut server = configure(listener);

            assert_eq!(
                core::engine::HttpTransport::url_label(&server),
                format!("http://{addr}/mcp"),
                "{order}"
            );

            let (ctx, _rx) = server.build_context_and_engine().unwrap();
            assert_eq!(ctx.addr(), addr, "{order}");
            assert!(
                matches!(ctx.origin_policy, core::origin::OriginPolicy::Loopback),
                "{order}"
            );
        }
    }

    /// The listener stays with the engine it was handed to: past a swap,
    /// `bind` sets the address again.
    #[cfg(feature = "http-server-volga")]
    #[test]
    fn a_swapped_engine_drops_the_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = HttpServer::new("0.0.0.0:3000")
            .with_listener(listener)
            .with_engine(MockEngine::default())
            .bind("0.0.0.0:3001");

        assert_eq!(
            core::engine::HttpTransport::url_label(&server),
            "http://0.0.0.0:3001/mcp"
        );
    }

    /// The Volga engine serves on the listener it is handed, not on the bind
    /// address -- here one nothing could serve on.
    #[cfg(feature = "http-server-volga")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_volga_engine_serves_on_a_handed_listener() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut server = HttpServer::new("256.0.0.1:1").with_listener(listener);
        bind_gate(&server);
        let handle = <HttpServer<_, _> as Transport>::start(&mut server).unwrap();

        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
            .await
            .expect("the server answers")
            .unwrap();
        assert!(
            response.starts_with(b"HTTP/1.1 "),
            "{}",
            String::from_utf8_lossy(&response)
        );

        handle.token.cancel();
        assert!(handle.drained.wait_or_abort(Duration::from_secs(5)).await);
    }
}

/// A transport that refuses to start has to refuse as a whole: the client puts
/// it back and lets the caller try again
/// (<https://github.com/RomanEmreis/neva/issues/131>), and a transport that
/// spent half of itself on the way to the error would fail the retry somewhere
/// else, with something else to say.
///
/// Both refusals a client transport has are configuration it is given under a
/// feature, so the module goes with them.
#[cfg(all(
    test,
    feature = "http-client",
    any(feature = "client-tls", feature = "client-oauth")
))]
mod client_start_tests {
    use super::*;

    /// Asked twice on purpose: the second answer is the one that says nothing
    /// was consumed by the first.
    fn refuses_twice(http: &mut HttpClient, expected: &str) {
        for attempt in 1..=2 {
            let Err(err) = http.start() else {
                panic!("attempt {attempt}: a transport that cannot be prepared must not start");
            };
            assert!(
                err.to_string().contains(expected),
                "attempt {attempt}: expected `{expected}`, got: {err}"
            );
        }
        assert!(
            http.sender.rx.is_some(),
            "a start that failed must not have taken the writer"
        );
    }

    /// Certificates are read from disk when the transport starts, and the read
    /// can fail. It used to be logged and answered with `Ok`, so the caller
    /// heard about it as a request timeout once the handshake went unanswered.
    #[cfg(feature = "client-tls")]
    #[test]
    fn a_certificate_that_cannot_be_read_fails_the_start() {
        let mut http =
            HttpClient::default().with_tls(|tls| tls.with_ca("/neva/no/such/directory/ca.pem"));

        // The io error's wording is the platform's; that it is the same error
        // both times, and that the configuration is still here to produce it,
        // is this crate's.
        let first = <HttpClient as Transport>::start(&mut http)
            .err()
            .map(|err| err.to_string())
            .expect("an unreadable CA file must fail the start");
        refuses_twice(&mut http, &first);
        assert!(
            http.tls_config.is_some(),
            "the TLS configuration outlives the start it failed"
        );
    }

    /// The same for an OAuth configuration the session refuses. `OAuthSession`
    /// takes the configuration it is given, so this is the case that used to
    /// leave the transport with no OAuth at all -- a retry would have
    /// connected unauthenticated.
    #[cfg(feature = "client-oauth")]
    #[test]
    fn a_refused_oauth_configuration_fails_the_start() {
        let mut http = HttpClient::default().with_oauth(|oauth| {
            oauth
                .with_client_id("mcp-cli")
                .with_client_id_document("https://example.com/clients/mcp-cli")
        });

        refuses_twice(&mut http, "alternatives");
        assert!(
            http.oauth.is_some(),
            "the configuration that was refused is still the transport's"
        );
    }
}
