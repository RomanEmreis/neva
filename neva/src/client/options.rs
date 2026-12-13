//! MCP client options

use crate::PROTOCOL_VERSIONS;
use crate::client::notification_handler::NotificationsHandler;
use crate::error::Error;
use crate::transport::{
    StdIoClient, Transport, TransportHandle, TransportProto, stdio::options::StdIoOptions,
};
use crate::types::SamplingCapability;
use crate::types::elicitation::ElicitationHandler;
use crate::types::sampling::SamplingHandler;
use crate::types::{ElicitationCapability, Implementation};
use crate::types::{Root, RootsCapability, Uri};
use std::collections::HashMap;
use std::fmt::{Debug, Formatter};
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "tasks")]
use crate::types::ClientTasksCapability;

#[cfg(feature = "http-client")]
use crate::transport::http::HttpClient;

const DEFAULT_REQUEST_TIMEOUT: u64 = 10; // 10 seconds

/// Default cap on MRTR re-issue rounds for a single request or a batched one.
#[cfg(not(feature = "legacy-spec"))]
const DEFAULT_MAX_MRTR_ROUNDS: usize = 8;

/// The W3C Trace Context a [`TraceContextProvider`] returns, injected into an outbound
/// request's `_meta`.
#[cfg(not(feature = "legacy-spec"))]
#[derive(Debug, Clone)]
pub struct TraceContext {
    /// `traceparent` carrier; always required when a context is returned.
    pub traceparent: String,
    /// Vendor-specific `tracestate`, when available.
    pub tracestate: Option<String>,
    /// W3C `baggage` -- application-defined key/value context propagated
    /// alongside the trace, when available.
    pub baggage: Option<String>,
}

/// A callback returning the current W3C Trace Context, set with
/// [`McpOptions::with_trace_context_provider`].
///
/// It is called once per outbound request; `None` sends that request without one.
#[cfg(not(feature = "legacy-spec"))]
pub type TraceContextProvider = Arc<dyn Fn() -> Option<TraceContext> + Send + Sync>;

/// The client's configuration: transport, name and version, capabilities and timeouts.
///
/// Configured through [`Client::with_options`](crate::Client::with_options), which hands the
/// options to a closure and keeps what it returns.
///
/// # Example
/// ```no_run
/// use neva::Client;
///
/// let client = Client::new()
///     .with_options(|opt| opt
///         .with_stdio("npx", ["-y", "@modelcontextprotocol/server-everything"])
///         .with_name("my-client"));
/// ```
pub struct McpOptions {
    /// Information of current client's implementation
    pub(crate) implementation: Implementation,

    /// `x-mcp-header` annotations recorded from `tools/list`, shared with the
    /// HTTP transport so a `tools/call` can mirror the designated arguments.
    #[cfg(all(feature = "http-client", not(feature = "legacy-spec")))]
    pub(crate) param_headers: crate::shared::param_headers::Registry,

    /// Tools the current listing withdrew over a malformed `x-mcp-header`
    /// declaration, kept so a call naming one anyway can be refused.
    #[cfg(all(feature = "http-client", not(feature = "legacy-spec")))]
    pub(crate) rejected_tools: dashmap::DashSet<String>,

    /// Request timeout
    pub(super) timeout: Duration,

    /// Roots capability options
    pub(super) roots_capability: Option<RootsCapability>,

    /// Sampling capability options
    pub(super) sampling_capability: Option<SamplingCapability>,

    /// Elicitation capability options
    pub(super) elicitation_capability: Option<ElicitationCapability>,

    /// Client tasks capability options
    #[cfg(feature = "tasks")]
    pub(super) tasks_capability: Option<ClientTasksCapability>,

    /// MCP Apps capability options: which content types this client can render.
    #[cfg(feature = "apps")]
    pub(super) apps_capability: Option<crate::types::AppsCapability>,

    /// Represents a handler function that runs when received a "sampling/createMessage" request
    pub(super) sampling_handler: Option<SamplingHandler>,

    /// Represents a handler function that runs when received a "elicitation/create" request
    pub(super) elicitation_handler: Option<ElicitationHandler>,

    /// Represents a hash map of notification handlers
    pub(super) notification_handler: Option<Arc<NotificationsHandler>>,

    /// An MCP version that a client supports
    protocol_ver: Option<&'static str>,

    /// Current transport protocol that the server uses
    proto: Option<TransportProto>,

    /// Represents a list of roots that the client supports
    roots: HashMap<Uri, Root>,

    /// Optional W3C Trace Context provider. Invoked before each outbound
    /// request; the returned tuple is injected into the request's `_meta`.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) trace_context_provider: Option<TraceContextProvider>,

    /// Cap on MRTR re-issue rounds before the client gives up on a request
    /// (guards against a server that never converges).
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) max_mrtr_rounds: usize,

    /// The dual-mode runtime switch: which protocol generation the
    /// connected peer speaks. Shared with the transport so per-request
    /// behavior (headers) follows the handshake outcome.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) peer_mode: crate::shared::PeerMode,

    /// Request-scoped logging level attached to every outbound request's
    /// `_meta["io.modelcontextprotocol/logLevel"]` (MCP 2026-07-28). Replaces
    /// the removed global `logging/setLevel`.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) log_level: Option<crate::types::notification::LoggingLevel>,
}

impl Debug for McpOptions {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let mut binding = f.debug_struct("McpOptions");
        let dbg = binding
            .field("implementation", &self.implementation)
            .field("timeout", &self.timeout)
            .field("elicitation_capability", &self.elicitation_capability);

        let dbg = dbg
            .field("roots_capability", &self.roots_capability)
            .field("sampling_capability", &self.sampling_capability);

        let dbg = dbg.field("protocol_ver", &self.protocol_ver);

        let dbg = dbg.field("roots", &self.roots);

        #[cfg(feature = "tasks")]
        dbg.field("tasks_capability", &self.tasks_capability);

        dbg.finish()
    }
}

impl Default for McpOptions {
    #[inline]
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_REQUEST_TIMEOUT),
            implementation: Default::default(),
            #[cfg(all(feature = "http-client", not(feature = "legacy-spec")))]
            param_headers: Default::default(),
            #[cfg(all(feature = "http-client", not(feature = "legacy-spec")))]
            rejected_tools: Default::default(),
            roots: Default::default(),
            roots_capability: None,
            sampling_capability: None,
            elicitation_capability: None,
            #[cfg(feature = "tasks")]
            tasks_capability: None,
            #[cfg(feature = "apps")]
            apps_capability: None,
            proto: None,
            protocol_ver: None,
            sampling_handler: None,
            elicitation_handler: None,
            notification_handler: None,
            #[cfg(not(feature = "legacy-spec"))]
            trace_context_provider: None,
            #[cfg(not(feature = "legacy-spec"))]
            max_mrtr_rounds: DEFAULT_MAX_MRTR_ROUNDS,
            #[cfg(not(feature = "legacy-spec"))]
            peer_mode: Default::default(),
            #[cfg(not(feature = "legacy-spec"))]
            log_level: None,
        }
    }
}

impl McpOptions {
    /// Sets the transport to stdio: the client spawns `command` with `args` and talks to it
    /// over the child's stdin and stdout.
    ///
    /// It replaces a transport set earlier. The process is spawned by
    /// [`Client::connect`](crate::Client::connect), which fails if it cannot be.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_stdio("cargo", ["run", "-p", "server"]));
    /// ```
    pub fn with_stdio<T>(mut self, command: &'static str, args: T) -> Self
    where
        T: IntoIterator<Item = &'static str>,
    {
        self.proto = Some(TransportProto::StdioClient(StdIoClient::new(
            StdIoOptions::new(command, args),
        )));
        self
    }

    /// Sets one end of an in-memory pipe as the transport: stdio, minus the
    /// process. Used by [`testing`](crate::testing).
    #[cfg(feature = "testing")]
    pub(crate) fn with_in_memory(mut self, link: tokio::io::DuplexStream) -> Self {
        self.proto = Some(TransportProto::StdioClient(StdIoClient::in_memory(link)));
        self
    }

    /// Sets the transport to Streamable HTTP, configured by `config`.
    ///
    /// `config` takes a client with the defaults - `127.0.0.1:3000`, endpoint `/mcp` - and
    /// returns it changed. It replaces a transport set earlier.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .bind("127.0.0.1:8080")
    ///         .with_endpoint("/api/mcp")));
    /// ```
    #[cfg(feature = "http-client")]
    pub fn with_http<F: FnOnce(HttpClient) -> HttpClient>(mut self, config: F) -> Self {
        self.proto = Some(TransportProto::HttpClient(Box::new(config(
            HttpClient::default(),
        ))));
        self
    }

    /// Sets the transport to Streamable HTTP, with the defaults.
    ///
    /// The defaults are:
    /// - address: `127.0.0.1:3000`
    /// - endpoint: `/mcp`
    ///
    /// It replaces a transport set earlier.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_default_http());
    /// ```
    #[cfg(feature = "http-client")]
    pub fn with_default_http(self) -> Self {
        self.with_http(|http| http)
    }

    /// Sets the client's name, which the server sees in `clientInfo`.
    ///
    /// Default: `neva`.
    ///
    /// # Example
    /// ```
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_name("my-client"));
    /// # let _ = client;
    /// ```
    pub fn with_name(mut self, name: &str) -> Self {
        self.implementation.name = name.into();
        self
    }

    /// Sets the client's version, which the server sees in `clientInfo`.
    ///
    /// Default: the version of neva itself.
    ///
    /// # Example
    /// ```
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_version(env!("CARGO_PKG_VERSION")));
    /// # let _ = client;
    /// ```
    pub fn with_version(mut self, ver: &str) -> Self {
        self.implementation.version = ver.into();
        self
    }

    /// Sets the MCP version the client offers in the `initialize` handshake.
    ///
    /// Default: the latest legacy protocol version.
    ///
    /// The default build always speaks MCP 2026-07-28 first; the version set here is what it
    /// falls back to for a server that rejects `server/discover`.
    ///
    /// # Example
    /// ```
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_mcp_version("2025-06-18"));
    /// # let _ = client;
    /// ```
    pub fn with_mcp_version(mut self, ver: &'static str) -> Self {
        self.protocol_ver = Some(ver);
        self
    }

    /// Declares the roots capability, configured by `config`.
    ///
    /// `config` takes the capability with every flag off and returns it changed. The roots
    /// themselves are added with [`add_root`](Self::add_root).
    #[deprecated(
        note = "Roots are deprecated in MCP 2026-07-28: the capability-driven `roots/list` request is gone and the ability is re-homed onto MRTR -- see `Context::list_roots`. Under MCP 2026-07-28 this configures what the client answers MRTR `roots/list` input requests with."
    )]
    pub fn with_roots<T>(mut self, config: T) -> Self
    where
        T: FnOnce(RootsCapability) -> RootsCapability,
    {
        self.roots_capability = Some(config(Default::default()));
        self
    }

    /// Declares the sampling capability, configured by `config`.
    ///
    /// `config` takes the capability with every flag off and returns it changed. The requests
    /// are answered by the handler set with
    /// [`Client::map_sampling`](crate::Client::map_sampling).
    #[deprecated(
        note = "Sampling is deprecated in MCP 2026-07-28: the capability-driven `sampling/createMessage` request is gone and the ability is re-homed onto MRTR -- see `Context::sample`."
    )]
    pub fn with_sampling<T>(mut self, config: T) -> Self
    where
        T: FnOnce(SamplingCapability) -> SamplingCapability,
    {
        self.sampling_capability = Some(config(Default::default()));
        self
    }

    /// Declares the elicitation capability, configured by `config`.
    ///
    /// `config` takes the capability with no mode declared and returns it changed. The
    /// requests are answered by the handler set with
    /// [`Client::map_elicitation`](crate::Client::map_elicitation).
    ///
    /// # Example
    /// ```
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_elicitation(|e| e.with_form()));
    /// # let _ = client;
    /// ```
    pub fn with_elicitation<T>(mut self, config: T) -> Self
    where
        T: FnOnce(ElicitationCapability) -> ElicitationCapability,
    {
        self.elicitation_capability = Some(config(Default::default()));
        self
    }

    /// Declares the tasks capability, configured by `config`.
    ///
    /// `config` takes the capability with nothing declared and returns it changed.
    ///
    /// # Example
    /// ```
    /// use neva::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_tasks(|tasks| tasks.with_all()));
    /// # let _ = client;
    /// ```
    #[cfg(feature = "tasks")]
    #[cfg(feature = "legacy-spec")]
    pub fn with_tasks<T>(mut self, config: T) -> Self
    where
        T: FnOnce(ClientTasksCapability) -> ClientTasksCapability,
    {
        self.tasks_capability = Some(config(Default::default()));
        self
    }

    /// Declares support for the Tasks extension.
    ///
    /// Under MCP 2026-07-28 the extension capability carries no settings --
    /// declaring it at all is what tells the server this client can handle a
    /// `CreateTaskResult` -- so this takes no configuration.
    ///
    /// # Examples
    ///
    /// ```
    /// use neva::Client;
    ///
    /// let client = Client::new().with_options(|opt| opt.with_tasks());
    /// # let _ = client;
    /// ```
    #[cfg(feature = "tasks")]
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_tasks(mut self) -> Self {
        self.tasks_capability = Some(ClientTasksCapability::default());
        self
    }

    /// Declares support for MCP Apps.
    ///
    /// Advertises `io.modelcontextprotocol/ui` with the one content type the
    /// specification defines,
    /// [`APP_MIME_TYPE`](crate::types::APP_MIME_TYPE), so a server can offer
    /// UI-bound tools instead of a text-only fallback. `mimeTypes` is required
    /// by the specification: a client that names none has not declared support.
    ///
    /// Declaring it is a promise about *rendering*, so make it only if
    /// something on this side actually shows the HTML, such as a client
    /// embedding a webview.
    ///
    /// # Where it is sent
    ///
    /// Under `capabilities.extensions`, wherever the connection declares its
    /// capabilities. MCP 2026-07-28 has no handshake, so that is every
    /// request's `_meta` (`io.modelcontextprotocol/clientCapabilities`), which
    /// a neva server reads with `Context::supports_apps`. The `initialize`
    /// handshake carries it too: every connection in a `legacy-spec` build, and
    /// the dual-mode fallback in a 2026-07-28 one.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "apps")] {
    /// use neva::Client;
    ///
    /// let client = Client::new().with_options(|opt| opt.with_apps());
    /// # let _ = client;
    /// # }
    /// ```
    #[cfg(feature = "apps")]
    pub fn with_apps(mut self) -> Self {
        self.apps_capability = Some(crate::types::AppsCapability::new());
        self
    }

    /// Declares support for MCP Apps, naming the content types this client can
    /// render.
    ///
    /// The general form of [`Self::with_apps`], for a client that renders
    /// something beyond -- or instead of --
    /// [`APP_MIME_TYPE`](crate::types::APP_MIME_TYPE). The initial
    /// specification defines only that one; the rest are reserved.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "apps")] {
    /// use neva::{Client, types::APP_MIME_TYPE};
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_app_mime_types([APP_MIME_TYPE]));
    /// # let _ = client;
    /// # }
    /// ```
    #[cfg(feature = "apps")]
    pub fn with_app_mime_types<T, I>(mut self, mime_types: T) -> Self
    where
        T: IntoIterator<Item = I>,
        I: Into<String>,
    {
        self.apps_capability = Some(crate::types::AppsCapability::with_mime_types(mime_types));
        self
    }

    /// Sets how long the client waits for the server to answer a request.
    ///
    /// A request left unanswered that long fails with a timeout error.
    ///
    /// Default: 10 seconds.
    ///
    /// # Example
    /// ```
    /// use neva::Client;
    /// use std::time::Duration;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_timeout(Duration::from_secs(30)));
    /// # let _ = client;
    /// ```
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets the maximum number of MRTR re-issue rounds the client drives for a
    /// single request (and per request across a batch) before giving up with an
    /// error.
    ///
    /// It guards against a server that keeps requesting input without ever
    /// converging.
    ///
    /// This counts *re-issues* only -- the initial send is always made on top of
    /// this budget. So `1` permits a normal one-question flow (initial send ->
    /// `input_required` -> one retry -> final), and `0` sends the request once and
    /// fails if it elicits at all.
    ///
    /// Default: 8.
    ///
    /// # Example
    /// ```no_run
    /// use neva::client::Client;
    ///
    /// let client = Client::new()
    ///     .with_options(|o| o.with_max_mrtr_rounds(16));
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_max_mrtr_rounds(mut self, rounds: usize) -> Self {
        self.max_mrtr_rounds = rounds;
        self
    }

    /// Sets the request-scoped logging level (MCP 2026-07-28).
    ///
    /// The level is attached to every outbound request's
    /// `_meta["io.modelcontextprotocol/logLevel"]`; the server delivers
    /// `notifications/message` at or above this severity while handling the
    /// request. This replaces the removed global `logging/setLevel` handshake.
    ///
    /// Deprecated on arrival: the 2026-07-28 draft marks the logging surface
    /// deprecated, and it is expected to be removed in a future revision.
    ///
    /// # Example
    /// ```no_run
    /// use neva::client::Client;
    /// use neva::types::notification::LoggingLevel;
    ///
    /// # #[allow(deprecated)]
    /// let client = Client::new()
    ///     .with_options(|o| o.with_log_level(LoggingLevel::Warning));
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    #[deprecated(
        note = "Request-scoped logging is deprecated in MCP 2026-07-28 and may be removed in a future revision."
    )]
    pub fn with_log_level(mut self, level: crate::types::notification::LoggingLevel) -> Self {
        self.log_level = Some(level);
        self
    }

    /// Sets the W3C Trace Context provider, called before each outbound request.
    ///
    /// The [`TraceContext`] it returns is injected into the request's `_meta`; `None` sends the
    /// request without one. A request that already carries a `traceparent`, set through
    /// [`CallToolRequestParams::with_meta`](crate::types::CallToolRequestParams::with_meta)
    /// say, keeps its own.
    ///
    /// # Example
    /// ```
    /// use neva::Client;
    /// use neva::client::options::TraceContext;
    ///
    /// let client = Client::new()
    ///     .with_options(|opt| opt.with_trace_context_provider(|| Some(TraceContext {
    ///         traceparent: "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".into(),
    ///         tracestate: None,
    ///         baggage: None,
    ///     })));
    /// # let _ = client;
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_trace_context_provider<F>(mut self, f: F) -> Self
    where
        F: Fn() -> Option<TraceContext> + Send + Sync + 'static,
    {
        self.trace_context_provider = Some(std::sync::Arc::new(f));
        self
    }

    /// Returns a Model Context Protocol version that client supports
    ///
    /// Under MCP 2026-07-28 the 2026-07-28 version is pinned and the
    /// legacy override is read via
    /// [`legacy_protocol_ver`](Self::legacy_protocol_ver) instead.
    #[cfg(feature = "legacy-spec")]
    #[inline]
    pub(crate) fn protocol_ver(&self) -> &'static str {
        match self.protocol_ver {
            Some(ver) => ver,
            None => PROTOCOL_VERSIONS.last().unwrap(),
        }
    }

    /// Starts the configured transport and hands it over, together with the
    /// handle it was started with.
    ///
    /// A `start` that failed leaves the transport in `self.proto`, which is
    /// what makes a failed [`Client::connect`](crate::Client::connect)
    /// retryable on the same client: a stdio server that cannot be spawned
    /// fails during `start`, before anything has been moved into a task, so
    /// the configured transport is still here for the next attempt. Taking it
    /// out unconditionally -- as this did before
    /// <https://github.com/RomanEmreis/neva/issues/131> -- left the second
    /// attempt with no transport at all, and the caller was told the transport
    /// had never been specified.
    ///
    /// Once `start` returns, the transport is live and belongs to the caller:
    /// a later failure (a handshake that the server rejects) is not undone by
    /// putting it back, because a retry needs a fresh child process anyway.
    ///
    /// What is retryable is therefore exactly what `start` refuses as a whole,
    /// which both transports are built to do: the stdio handshake fails before
    /// it touches its own channels, and the HTTP transport decides every
    /// refusal before it takes anything. A transport that consumed part of
    /// itself on the way to an error would be put back half-used, and the
    /// retry would fail somewhere else with something else to say.
    pub(crate) fn start_transport(&mut self) -> Result<(TransportProto, TransportHandle), Error> {
        // Hand the dual-mode switch to the HTTP transport so request
        // headers follow the negotiated protocol generation. Only the
        // HTTP transport carries them, so this is gated on `http-client`
        // as well -- stdio-only 2026-07-28 clients (no `TransportProto::HttpClient`
        // variant at all) pass the transport through untouched.
        //
        // Applied in place, to the stored transport rather than to a value on
        // its way out: a retry then re-applies the same two settings to the
        // same transport, which is only harmless because both setters assign.
        #[cfg(all(not(feature = "legacy-spec"), feature = "http-client"))]
        if let Some(TransportProto::HttpClient(http)) = self.proto.as_mut() {
            http.set_peer_mode(self.peer_mode.clone());
            http.set_param_headers(self.param_headers.clone());
        }

        let Some(mut proto) = self.proto.take() else {
            return Err(TransportProto::not_configured());
        };
        match proto.start() {
            // Running: it belongs to the caller now.
            Ok(handle) => Ok((proto, handle)),
            // Not running, so nothing has been consumed -- put it back, and
            // the next attempt is a real attempt.
            Err(err) => {
                self.proto = Some(proto);
                Err(err)
            }
        }
    }

    /// The newest legacy protocol version -- what the dual-mode fallback
    /// negotiates with a legacy peer. Honors a legacy
    /// [`with_mcp_version`](Self::with_mcp_version) override.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn legacy_protocol_ver(&self) -> &'static str {
        match self.protocol_ver {
            Some(ver) if ver != crate::LATEST_PROTOCOL_VERSION => ver,
            _ => PROTOCOL_VERSIONS
                .iter()
                .rev()
                .find(|ver| **ver != crate::LATEST_PROTOCOL_VERSION)
                .copied()
                .unwrap_or("2025-11-25"),
        }
    }

    /// Adds a root
    pub fn add_root(&mut self, root: Root) -> &mut Root {
        self.roots.entry(root.uri.clone()).or_insert(root)
    }

    /// Adds multiple roots
    pub fn add_roots<T, I>(&mut self, roots: I) -> &mut Self
    where
        T: Into<Root>,
        I: IntoIterator<Item = T>,
    {
        let roots = roots.into_iter().map(|item| {
            let root: Root = item.into();
            (root.uri.clone(), root)
        });
        self.roots.extend(roots);
        self
    }

    /// Returns a list of defined Roots
    pub fn roots(&self) -> Vec<Root> {
        self.roots.values().cloned().collect()
    }

    /// Registers a handler for sampling requests
    pub(crate) fn add_sampling_handler(&mut self, handler: SamplingHandler) {
        self.sampling_handler = Some(handler);
    }

    /// Registers a handler for elicitation requests
    pub(crate) fn add_elicitation_handler(&mut self, handler: ElicitationHandler) {
        self.elicitation_handler = Some(handler);
    }

    /// Returns [`RootsCapability`] if configured.
    /// If not configured but at least one [`Root`] exists, returns [`Default`].
    /// Otherwise, returns `None`.
    pub(crate) fn roots_capability(&self) -> Option<RootsCapability> {
        self.roots_capability
            .clone()
            .or_else(|| (!self.roots.is_empty()).then(Default::default))
    }

    /// Returns [`SamplingCapability`] if configured.
    /// If not configured but a sampling handler exists, it returns [`Default`].
    /// Otherwise, returns `None`.
    pub(crate) fn sampling_capability(&self) -> Option<SamplingCapability> {
        self.sampling_capability
            .clone()
            .or_else(|| self.sampling_handler.is_some().then(Default::default))
    }

    /// Returns [`ElicitationCapability`] if configured.
    /// If not configured but an elicitation handler exists, it returns [`Default`].
    /// Otherwise, returns `None`.
    pub(crate) fn elicitation_capability(&self) -> Option<ElicitationCapability> {
        self.elicitation_capability
            .clone()
            .or_else(|| self.elicitation_handler.is_some().then(Default::default))
    }

    /// Returns [`ClientTasksCapability`] if configured.
    ///
    /// Otherwise, returns `None`.
    #[cfg(feature = "tasks")]
    pub(crate) fn tasks_capability(&self) -> Option<ClientTasksCapability> {
        self.tasks_capability.clone()
    }

    /// The `capabilities.extensions` map this client advertises, or `None` when
    /// it declared no extension so the field is omitted on the wire.
    pub(crate) fn extensions(
        &self,
    ) -> Option<std::collections::HashMap<String, serde_json::Value>> {
        #[cfg_attr(not(feature = "apps"), allow(unused_mut))]
        let mut extensions = std::collections::HashMap::new();

        #[cfg(feature = "apps")]
        if let Some(capability) = self.apps_capability.as_ref()
            && let Ok(value) = serde_json::to_value(capability)
        {
            extensions.insert(crate::types::APPS_EXTENSION_ID.to_string(), value);
        }

        if extensions.is_empty() {
            None
        } else {
            Some(extensions)
        }
    }
}

#[cfg(test)]
mod tests {
    #[allow(unused_imports)]
    use super::*;

    /// An explicit `with_roots(..)` must survive an empty roots list: the MRTR
    /// flag is derived from this, and an empty `ListRootsResult` is a perfectly
    /// valid answer -- a client that opted in must still be askable.
    #[test]
    fn an_explicit_roots_capability_survives_an_empty_list() {
        #[allow(deprecated)]
        let opts = McpOptions::default().with_roots(|roots| roots);
        assert!(opts.roots().is_empty(), "no roots were added");
        assert!(
            opts.roots_capability().is_some(),
            "an explicit opt-in must not be dropped just because the list is empty"
        );

        // ...and with neither an opt-in nor any roots there is nothing to declare.
        let bare = McpOptions::default();
        assert!(bare.roots_capability().is_none());
    }

    /// Implicit sampling/elicitation capabilities follow the *installed
    /// handler*: advertising one a client cannot serve makes a legacy
    /// server send requests answered with `MethodNotFound`, while hiding
    /// one that is installed makes it skip the feature entirely.
    #[test]
    fn implicit_capabilities_follow_the_installed_handlers() {
        let mut opts = McpOptions::default();
        assert!(
            opts.sampling_capability().is_none(),
            "no sampling handler -- nothing to advertise"
        );
        assert!(
            opts.elicitation_capability().is_none(),
            "no elicitation handler -- nothing to advertise"
        );

        opts.add_sampling_handler(Arc::new(|_params| {
            Box::pin(async move { Ok(crate::types::sampling::CreateMessageResult::assistant()) })
        }));
        opts.add_elicitation_handler(Arc::new(|_params| {
            Box::pin(async move { crate::types::elicitation::ElicitResult::decline() })
        }));

        assert!(
            opts.sampling_capability().is_some(),
            "an installed sampling handler must be advertised"
        );
        assert!(
            opts.elicitation_capability().is_some(),
            "an installed elicitation handler must be advertised"
        );
    }

    #[test]
    #[cfg(not(feature = "legacy-spec"))]
    fn trace_context_provider_can_be_installed() {
        let opts = McpOptions::default().with_trace_context_provider(|| {
            Some(TraceContext {
                traceparent: "tp".into(),
                tracestate: Some("ts".into()),
                baggage: Some("bg".into()),
            })
        });
        let tc = (opts.trace_context_provider.as_ref().unwrap())().unwrap();
        assert_eq!(tc.traceparent, "tp");
        assert_eq!(tc.tracestate.as_deref(), Some("ts"));
    }

    /// MCP Apps: the client half of the negotiation is one entry in
    /// `capabilities.extensions`, and the specification makes `mimeTypes`
    /// required -- a peer that names none has not declared support.
    #[cfg(feature = "apps")]
    mod apps {
        use super::*;
        use crate::types::{APP_MIME_TYPE, APPS_EXTENSION_ID, AppsCapability};

        #[test]
        fn nothing_is_advertised_until_it_is_asked_for() {
            assert!(
                McpOptions::default().extensions().is_none(),
                "an empty map must be omitted from the wire, not sent as {{}}"
            );
        }

        #[test]
        fn with_apps_declares_the_one_content_type_the_spec_defines() {
            let extensions = McpOptions::default()
                .with_apps()
                .extensions()
                .expect("the extension is declared");

            assert_eq!(
                extensions.get(APPS_EXTENSION_ID),
                Some(&serde_json::json!({ "mimeTypes": [APP_MIME_TYPE] }))
            );
        }

        #[test]
        fn mime_types_may_be_named_explicitly() {
            let extensions = McpOptions::default()
                .with_app_mime_types(["text/uri-list"])
                .extensions()
                .expect("the extension is declared");

            assert_eq!(
                extensions.get(APPS_EXTENSION_ID),
                Some(&serde_json::json!({ "mimeTypes": ["text/uri-list"] }))
            );
        }

        #[test]
        fn what_the_client_writes_is_what_a_server_reads_back() {
            // The round trip a server's `supports_apps` check makes.
            let extensions = McpOptions::default().with_apps().extensions().unwrap();
            let settings = extensions.get(APPS_EXTENSION_ID).unwrap().clone();

            let capability: AppsCapability = serde_json::from_value(settings).unwrap();

            assert!(capability.supports_html());
        }

        #[test]
        fn a_client_naming_no_types_does_not_declare_support() {
            let extensions = McpOptions::default()
                .with_app_mime_types(Vec::<String>::new())
                .extensions()
                .unwrap();
            let settings = extensions.get(APPS_EXTENSION_ID).unwrap().clone();

            let capability: AppsCapability = serde_json::from_value(settings).unwrap();

            assert!(
                !capability.supports_html(),
                "`mimeTypes` is required, so an empty list is not a declaration"
            );
        }

        #[test]
        fn the_handshake_carries_the_map() {
            use crate::types::ClientCapabilities;

            let options = McpOptions::default().with_apps();
            let capabilities = ClientCapabilities {
                #[cfg(any(feature = "legacy-spec", feature = "client"))]
                roots: None,
                #[cfg(any(feature = "legacy-spec", feature = "client"))]
                sampling: None,
                elicitation: None,
                #[cfg(all(feature = "tasks", any(feature = "legacy-spec", feature = "client")))]
                tasks: None,
                extensions: options.extensions(),
                experimental: None,
            };

            let json = serde_json::to_value(&capabilities).unwrap();

            assert_eq!(
                json["extensions"][APPS_EXTENSION_ID]["mimeTypes"][0],
                APP_MIME_TYPE
            );
        }
    }

    /// <https://github.com/RomanEmreis/neva/issues/131>: a `start` that failed
    /// leaves the configured transport where it was, so the next attempt
    /// starts the same one again. Taking it out first made every attempt after
    /// the first report a transport that had never been specified -- which the
    /// caller had, on the line above.
    #[tokio::test]
    async fn a_failed_start_leaves_the_transport_in_place() {
        // Nothing is spawned: the command does not exist, which is the failure
        // an embedder is most likely to want to retry (a typo, a server that
        // is not built yet).
        const COMMAND: &str = "neva-nonexistent-server-for-issue-131-repro";
        let mut options = McpOptions::default().with_stdio(COMMAND, []);

        // Three, not two: the second attempt must not be a one-off recovery
        // that leaves the options in a worse state than it found them.
        for attempt in 1..=3 {
            let Err(err) = options.start_transport() else {
                panic!("attempt {attempt}: a server that cannot be spawned must not start");
            };
            assert!(
                err.to_string().contains(COMMAND),
                "attempt {attempt}: every attempt names the spawn failure, got: {err}"
            );
            assert!(
                options.proto.is_some(),
                "attempt {attempt}: the transport that failed to start is still configured"
            );
        }
    }

    /// The other half of the same rule: once `start` succeeds the transport is
    /// live and belongs to the caller, so the options let go of it. A second
    /// `connect` on a connected client would otherwise start a second child
    /// process behind the first one.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_started_transport_is_handed_over() {
        // `cat` is the cheapest well-behaved stdio peer there is: it reads
        // until its stdin closes and says nothing on its own.
        let mut options = McpOptions::default().with_stdio("cat", []);

        let Ok((_transport, handle)) = options.start_transport() else {
            panic!("`cat` must be spawnable");
        };
        assert!(
            options.proto.is_none(),
            "a running transport is the caller's, not the options'"
        );

        // Ends the child the handshake spawned.
        handle.token.cancel();

        // ...and with nothing left to start, the next attempt says so rather
        // than pretending to connect.
        let Err(err) = options.start_transport() else {
            panic!("there is no transport left to start");
        };
        assert!(
            err.to_string()
                .contains("Transport protocol must be specified")
        );
    }
}
