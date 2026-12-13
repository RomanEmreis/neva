//! The server's configuration: [`McpOptions`].

use crate::app::{collection::Collection, handler::RequestHandler};
#[cfg(feature = "http-server")]
use crate::transport::{HttpEngine, HttpServer};
use crate::transport::{StdIoServer, TransportProto};
use dashmap::DashMap;
#[cfg(feature = "legacy-spec")]
use dashmap::DashSet;
use std::fmt::{Debug, Formatter};
#[cfg(not(feature = "legacy-spec"))]
use std::sync::atomic::AtomicUsize;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[cfg(feature = "http-server-volga")]
use crate::transport::http::server::{DefaultClaims, VolgaEngine};

use crate::middleware::{Middleware, Middlewares};

use crate::PROTOCOL_VERSIONS;
use crate::types::{
    Cursor, Implementation, Prompt, PromptsCapability, ReadResourceResult, RequestId, Resource,
    ResourceTemplate, ResourcesCapability, Tool, ToolsCapability, Uri,
    resource::{Route, route::ResourceHandler},
};

#[cfg(feature = "tasks")]
use crate::shared::{TaskHandle, TaskTracker};
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
use crate::types::TaskPayload;
#[cfg(all(feature = "tracing", feature = "legacy-spec"))]
use crate::types::notification::LoggingLevel;
#[cfg(feature = "tasks")]
use crate::types::{ServerTasksCapability, Task};

#[cfg(all(feature = "tracing", feature = "legacy-spec"))]
use tracing_subscriber::{Registry, filter::LevelFilter, reload::Handle};

#[cfg(any(feature = "tasks", all(feature = "tracing", feature = "legacy-spec")))]
use crate::error::Error;
#[cfg(all(feature = "tracing", feature = "legacy-spec"))]
use crate::error::ErrorCode;

/// The server's options once it runs, shared by every request.
pub type RuntimeMcpOptions = Arc<McpOptions>;

/// The server's configuration: transport, name and version, instructions, capabilities and
/// timeouts.
///
/// Configured through [`App::with_options`](crate::App::with_options), which hands the options
/// to a closure and keeps what it returns.
///
/// # Example
/// ```no_run
/// use neva::App;
///
/// let app = App::new()
///     .with_options(|opt| opt
///         .with_stdio()
///         .with_name("weather")
///         .with_version("1.0.0"));
/// ```
pub struct McpOptions {
    /// Information of current server's implementation
    pub(crate) implementation: Implementation,

    /// Whether [`with_version`](Self::with_version) was ever called.
    ///
    /// `implementation.version` defaults to neva's own version, so its value
    /// alone cannot tell a version the author chose from one they inherited --
    /// and the two are told apart by
    /// [`App::server_manifest`](crate::App::server_manifest), which must not
    /// publish the SDK's version as the server's.
    #[cfg(feature = "registry")]
    pub(crate) version_is_explicit: bool,

    /// [`Self::implementation`] as the `serverInfo` every result carries
    /// under MCP 2026-07-28: serialized once, when the options freeze, rather
    /// than once per response.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) server_info: serde_json::Value,

    /// What the server tells the client about when and how to use it, set via
    /// [`with_instructions`](Self::with_instructions).
    instructions: Option<Box<str>>,

    /// Timeout for the requests from server to a client
    pub(crate) request_timeout: Duration,

    /// A map of tools, where the _key_ is a tool _name_
    pub(super) tools: Collection<Tool>,

    /// A map of prompts, where the _key_ is a prompt _name_
    pub(super) prompts: Collection<Prompt>,

    /// A map of resources, where the _key_ is a resource name
    pub(super) resources: Collection<Resource>,

    /// A flat map of resource templates, where the _key_ is a resource template name
    pub(super) resources_templates: Collection<ResourceTemplate>,

    /// Holds current subscriptions to resource changes
    #[cfg(feature = "legacy-spec")]
    pub(super) resource_subscriptions: DashSet<Uri>,

    /// Live `subscriptions/listen` streams (MCP 2026-07-28).
    ///
    /// Replaces [`Self::resource_subscriptions`]: a per-resource subscription
    /// is now a URI inside a listen filter, scoped to that stream's lifetime.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) subscriptions: crate::app::subscriptions::SubscriptionRegistry,

    /// Cancelled when the server shuts down, so long-lived requests
    /// (`subscriptions/listen`) can close gracefully instead of being dropped
    /// mid-stream.
    ///
    /// Deliberately *not* the transport's token. Both used to be one, and a
    /// subscription's graceful-close result then raced a writer that broke out
    /// of its loop on the very same signal -- see
    /// [`App::run`](crate::App::run) for the two-phase shutdown that replaced
    /// it.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) shutdown: CancellationToken,

    /// Messages whose middleware pipeline has started and not yet finished.
    ///
    /// The count drops only after the terminal middleware has handed the
    /// response to the transport sender, which is what makes "zero" mean
    /// "everything produced so far is queued" -- the condition the shutdown
    /// drain waits on.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) in_flight: Arc<AtomicUsize>,

    /// An ordered list of middlewares
    pub(super) middlewares: Option<Middlewares>,

    /// Tools capability options
    tools_capability: Option<ToolsCapability>,

    /// Resource capability options
    resources_capability: Option<ResourcesCapability>,

    /// Prompts capability options
    prompts_capability: Option<PromptsCapability>,

    /// Server tasks capability options
    #[cfg(feature = "tasks")]
    tasks_capability: Option<ServerTasksCapability>,

    /// `ui://` MCP Apps resources, keyed by URI.
    ///
    /// Held rather than registered on the spot: `add_ui_resource` hands back a
    /// `&mut` that the caller keeps configuring, so both the read handler and
    /// the listing entry are materialized in [`McpOptions::into_runtime`],
    /// once nothing can change any more.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    ui_resources: std::collections::BTreeMap<String, crate::app::extension::UiResource>,

    /// Whether `ui://` resources also appear in `resources/list`.
    ///
    /// Off by default; see
    /// [`AppsExtension::with_listed_resources`](crate::app::extension::AppsExtension::with_listed_resources).
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    list_ui_resources: bool,

    /// Registered protocol extensions (MCP 2026-07-28), keyed by reverse-DNS
    /// id mapping to the extension's advertised capability value. Surfaced in
    /// `DiscoverResult` under `capabilities.extensions`.
    #[cfg(not(feature = "legacy-spec"))]
    extensions: std::collections::HashMap<String, serde_json::Value>,

    /// The last logging level set by the client
    #[cfg(all(feature = "tracing", feature = "legacy-spec"))]
    log_level: Option<Handle<LevelFilter, Registry>>,

    /// An MCP version that server supports
    protocol_ver: Option<&'static str>,

    /// Current transport protocol that this server uses
    proto: Option<TransportProto>,

    /// A resource template routing data structure
    resource_routes: Route,

    /// Currently running requests
    requests: DashMap<RequestId, CancellationToken>,

    /// Currently running tasks
    #[cfg(feature = "tasks")]
    pub(super) tasks: TaskTracker,

    /// Keyring used to encrypt and authenticate MRTR `requestState` (the AEAD
    /// key is derived from the secret the active kid names). Defaults to an
    /// ephemeral random single-key ring; multi-instance stateless deployments
    /// must set shared key material via
    /// [`crate::App::with_request_state_secret`] or
    /// [`crate::App::with_request_state_keys`].
    #[cfg(not(feature = "legacy-spec"))]
    request_state_keys: crate::types::mrtr::state::StateKeyring,

    /// Whether [`Self::request_state_keys`] was set explicitly (vs the
    /// ephemeral per-process default). Used to warn on startup about the
    /// multi-instance deployment footgun. Read only by the (tracing-gated)
    /// startup warning, so it is write-only in builds without an HTTP server
    /// or `tracing`.
    #[cfg(not(feature = "legacy-spec"))]
    #[cfg_attr(
        not(all(feature = "http-server", feature = "tracing")),
        allow(dead_code)
    )]
    request_state_secret_explicit: bool,

    /// TTL (seconds) embedded into MRTR `requestState`.
    #[cfg(not(feature = "legacy-spec"))]
    request_state_ttl_secs: u64,

    /// Service identity bound into MRTR `requestState`, set via
    /// [`crate::App::with_request_state_audience`]. `None` mints and demands
    /// an unbound state, which is what a deployment whose keyring is its own
    /// wants.
    #[cfg(not(feature = "legacy-spec"))]
    request_state_audience: Option<Box<str>>,

    /// Max encoded `requestState` blob length (bytes) before the server
    /// rejects the round-trip with "requestState too large".
    #[cfg(not(feature = "legacy-spec"))]
    max_state_bytes: usize,

    /// Store backing MRTR final-round idempotency. Defaults to a per-process
    /// in-memory cache; multi-instance deployments should set a shared store
    /// via [`crate::App::with_request_state_store`].
    #[cfg(not(feature = "legacy-spec"))]
    request_state_store: Arc<dyn crate::app::mrtr_store::DynRequestStateStore>,

    /// Carries subscribable notifications between instances of one logical
    /// server, set via [`crate::App::with_notification_bus`].
    ///
    /// `None` -- the default -- means notifications go straight to this
    /// instance's own [`Self::subscriptions`], which is all a single-instance
    /// server ever needs and costs nothing.
    #[cfg(not(feature = "legacy-spec"))]
    notification_bus: Option<Arc<dyn crate::app::notification_bus::DynNotificationBus>>,
}

impl Debug for McpOptions {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let mut binding = f.debug_struct("McpOptions");
        let dbg = binding
            .field("implementation", &self.implementation)
            .field("request_timeout", &self.request_timeout)
            .field("tools_capability", &self.tools_capability)
            .field("resources_capability", &self.resources_capability)
            .field("prompts_capability", &self.prompts_capability)
            .field("protocol_ver", &self.protocol_ver);

        #[cfg(feature = "tasks")]
        dbg.field("tasks_capability", &self.tasks_capability);

        #[cfg(all(feature = "tracing", feature = "legacy-spec"))]
        dbg.field("log_level", &self.log_level);

        dbg.finish()
    }
}

impl Default for McpOptions {
    #[inline]
    fn default() -> Self {
        Self {
            implementation: Default::default(),
            #[cfg(feature = "registry")]
            version_is_explicit: false,
            #[cfg(not(feature = "legacy-spec"))]
            server_info: serde_json::Value::Null,
            instructions: None,
            request_timeout: Duration::from_secs(10),
            tools: Collection::new(),
            resources: Collection::new(),
            prompts: Collection::new(),
            resources_templates: Collection::new(),
            proto: Default::default(),
            protocol_ver: Default::default(),
            tools_capability: Default::default(),
            resources_capability: Default::default(),
            prompts_capability: Default::default(),
            #[cfg(feature = "tasks")]
            tasks_capability: Default::default(),
            #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
            ui_resources: Default::default(),
            #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
            list_ui_resources: false,
            #[cfg(not(feature = "legacy-spec"))]
            extensions: Default::default(),
            resource_routes: Default::default(),
            requests: Default::default(),
            #[cfg(feature = "legacy-spec")]
            resource_subscriptions: Default::default(),
            #[cfg(not(feature = "legacy-spec"))]
            subscriptions: Default::default(),
            #[cfg(not(feature = "legacy-spec"))]
            shutdown: CancellationToken::new(),
            #[cfg(not(feature = "legacy-spec"))]
            in_flight: Default::default(),
            middlewares: None,
            #[cfg(all(feature = "tracing", feature = "legacy-spec"))]
            log_level: Default::default(),
            #[cfg(feature = "tasks")]
            tasks: TaskTracker::new(),
            #[cfg(not(feature = "legacy-spec"))]
            request_state_keys: {
                // Ephemeral random key from two v4 UUIDs (16 bytes each).
                // Non-panicking; sufficient for single-instance/dev.
                let mut key = [0u8; 32];
                key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
                key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
                crate::types::mrtr::state::StateKeyring::single(&key)
            },
            #[cfg(not(feature = "legacy-spec"))]
            request_state_secret_explicit: false,
            #[cfg(not(feature = "legacy-spec"))]
            request_state_ttl_secs: 300,
            #[cfg(not(feature = "legacy-spec"))]
            request_state_audience: None,
            #[cfg(not(feature = "legacy-spec"))]
            max_state_bytes: 8 * 1024,
            #[cfg(not(feature = "legacy-spec"))]
            request_state_store: Arc::new(crate::app::mrtr_store::InMemoryStateStore::new()),
            #[cfg(not(feature = "legacy-spec"))]
            notification_bus: None,
        }
    }
}

impl McpOptions {
    /// Sets the transport to stdio: the server reads requests from its stdin and writes
    /// responses to its stdout.
    ///
    /// It replaces a transport set earlier. The server stops once its stdin closes and the
    /// requests already read are answered.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_stdio());
    /// ```
    pub fn with_stdio(mut self) -> Self {
        self.proto = Some(TransportProto::StdIoServer(StdIoServer::new()));
        self
    }

    /// Sets one end of an in-memory pipe as the transport: stdio, minus the
    /// process. Used by [`testing`](crate::testing).
    #[cfg(feature = "testing")]
    pub(crate) fn with_in_memory(mut self, link: tokio::io::DuplexStream) -> Self {
        self.proto = Some(TransportProto::StdIoServer(StdIoServer::in_memory(link)));
        self
    }

    /// Sets the transport to Streamable HTTP, served by `http`.
    ///
    /// It takes an [`HttpServer`] on any [`HttpEngine`]; [`HttpServer::new`] builds one on the
    /// Volga engine. It replaces a transport set earlier.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "http-server-volga")] {
    /// use neva::App;
    /// use neva::transport::HttpServer;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.set_http(HttpServer::new("127.0.0.1:3000")));
    /// # }
    /// ```
    #[cfg(feature = "http-server")]
    pub fn set_http<C, E>(mut self, http: HttpServer<C, E>) -> Self
    where
        C: Send + Sync + 'static,
        E: HttpEngine,
    {
        self.proto = Some(TransportProto::HttpServer(Box::new(http)));
        self
    }

    /// Sets the transport to Streamable HTTP on the Volga engine, configured by `config`.
    ///
    /// `config` takes a server with the defaults - `127.0.0.1:3000`, endpoint `/mcp` - and
    /// returns it changed. It replaces a transport set earlier.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_http(|http| http
    ///         .bind("127.0.0.1:8080")
    ///         .with_endpoint("/api/mcp")));
    /// ```
    #[cfg(feature = "http-server-volga")]
    pub fn with_http<F>(mut self, config: F) -> Self
    where
        F: FnOnce(HttpServer<DefaultClaims, VolgaEngine>) -> HttpServer<DefaultClaims, VolgaEngine>,
    {
        self.proto = Some(TransportProto::HttpServer(Box::new(config(
            HttpServer::default(),
        ))));
        self
    }

    /// Sets the transport to Streamable HTTP on the Volga engine, with the defaults.
    ///
    /// The defaults are:
    /// - address: `127.0.0.1:3000`
    /// - endpoint: `/mcp`
    ///
    /// It replaces a transport set earlier.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_default_http());
    /// ```
    #[cfg(feature = "http-server-volga")]
    pub fn with_default_http(self) -> Self {
        self.with_http(|http| http)
    }

    /// Sets the server's name, which the client sees in `serverInfo`.
    ///
    /// Default: `neva`.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_name("weather"));
    /// # let _ = app;
    /// ```
    pub fn with_name(mut self, name: &str) -> Self {
        self.implementation.name = name.into();
        self
    }

    /// Sets the server's version, which the client sees in `serverInfo`.
    ///
    /// Default: the version of neva itself.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_version(env!("CARGO_PKG_VERSION")));
    /// # let _ = app;
    /// ```
    pub fn with_version(mut self, ver: &str) -> Self {
        self.implementation.version = ver.into();
        #[cfg(feature = "registry")]
        {
            self.version_is_explicit = true;
        }
        self
    }

    /// Sets the instructions the server gives the client: when and how
    /// to use it and its features.
    ///
    /// They go out as `instructions` in the `server/discover` result, or in
    /// the `initialize` result under `legacy-spec`. A client may pass them to
    /// its model, often before it has seen any tool, so this is the place to
    /// say what the tools are for when the model should reach for them
    /// unprompted.
    ///
    /// The spec sets no length limit, but clients may cut them: Claude Code
    /// keeps the first 4,096 characters.
    ///
    /// Default: none.
    ///
    /// # Examples
    ///
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new().with_options(|opt| opt
    ///     .with_name("memory")
    ///     .with_instructions("Recall before answering; record what you learn."));
    /// # let _ = app;
    /// ```
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into().into_boxed_str());
        self
    }

    /// Sets the MCP version the server offers in the `initialize` handshake.
    ///
    /// Default: the latest legacy protocol version.
    ///
    /// Available only under `legacy-spec`; the default build serves MCP 2026-07-28 alone.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_mcp_version("2025-06-18"));
    /// # let _ = app;
    /// ```
    #[cfg(feature = "legacy-spec")]
    pub fn with_mcp_version(mut self, ver: &'static str) -> Self {
        self.protocol_ver = Some(ver);
        self
    }

    /// Declares the tools capability, configured by `config`.
    ///
    /// `config` takes the capability with every flag off and returns it changed. Registering a
    /// tool declares the capability with every flag off; this is for turning one on.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_tools(|tools| tools.with_list_changed()));
    /// # let _ = app;
    /// ```
    pub fn with_tools<F>(mut self, config: F) -> Self
    where
        F: FnOnce(ToolsCapability) -> ToolsCapability,
    {
        self.tools_capability = Some(config(Default::default()));
        self
    }

    /// Declares the resources capability, configured by `config`.
    ///
    /// `config` takes the capability with every flag off and returns it changed. Registering a
    /// resource or a resource template declares the capability with every flag off; this is for
    /// turning one on.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_resources(|res| res
    ///         .with_list_changed()
    ///         .with_subscribe()));
    /// # let _ = app;
    /// ```
    pub fn with_resources<F>(mut self, config: F) -> Self
    where
        F: FnOnce(ResourcesCapability) -> ResourcesCapability,
    {
        self.resources_capability = Some(config(Default::default()));
        self
    }

    /// Declares the prompts capability, configured by `config`.
    ///
    /// `config` takes the capability with every flag off and returns it changed. Registering a
    /// prompt declares the capability with every flag off; this is for turning one on.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_prompts(|prompts| prompts.with_list_changed()));
    /// # let _ = app;
    /// ```
    pub fn with_prompts<F>(mut self, config: F) -> Self
    where
        F: FnOnce(PromptsCapability) -> PromptsCapability,
    {
        self.prompts_capability = Some(config(Default::default()));
        self
    }

    /// Declares the tasks capability, configured by `config`.
    ///
    /// `config` takes the capability with nothing declared and returns it changed.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_tasks(|tasks| tasks.with_all()));
    /// # let _ = app;
    /// ```
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub fn with_tasks<F>(mut self, config: F) -> Self
    where
        F: FnOnce(ServerTasksCapability) -> ServerTasksCapability,
    {
        self.tasks_capability = Some(config(Default::default()));
        self
    }

    /// Enables the Tasks extension.
    ///
    /// Under MCP 2026-07-28 tasks are an extension whose capability carries no
    /// settings, so this takes no configuration. The server declares it under
    /// `capabilities.extensions["io.modelcontextprotocol/tasks"]`, as
    /// [`TasksExtension`](crate::app::extension::TasksExtension) does.
    ///
    /// # Examples
    ///
    /// ```
    /// use neva::App;
    ///
    /// let app = App::new().with_options(|opt| opt.with_tasks());
    /// # let _ = app;
    /// ```
    #[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
    pub fn with_tasks(mut self) -> Self {
        use crate::app::extension::{Extension, TasksExtension};
        let capability = ServerTasksCapability::default();
        self.tasks_capability = Some(capability.clone());
        let ext = TasksExtension::new(capability);
        self.register_extension(ext.id(), ext.capability());
        self
    }

    /// Enables the MCP Apps extension.
    ///
    /// Advertises `io.modelcontextprotocol/ui` and takes the defaults: `ui://`
    /// resources answer `resources/read` and stay out of `resources/list`. To
    /// change that, register
    /// [`AppsExtension`](crate::app::extension::AppsExtension) directly through
    /// [`App::with_extension`](crate::App::with_extension).
    ///
    /// MCP Apps adds no methods to the server: a UI is metadata on ordinary
    /// tools and resources.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(all(not(feature = "legacy-spec"), feature = "apps"))] {
    /// use neva::App;
    ///
    /// let app = App::new().with_options(|opt| opt.with_apps());
    /// # let _ = app;
    /// # }
    /// ```
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    pub fn with_apps(mut self) -> Self {
        use crate::app::extension::{AppsExtension, Extension};
        let ext = AppsExtension::new();
        self.register_extension(ext.id(), ext.capability());
        self
    }

    /// Records an extension's advertised capability under its reverse-DNS id
    /// (MCP 2026-07-28). Used by [`crate::App::with_extension`] and by the
    /// `with_tasks` thin wrapper.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn register_extension(&mut self, id: &str, capability: serde_json::Value) {
        self.extensions.insert(id.into(), capability);
    }

    /// Sets the server tasks capability directly (used by the extension path).
    #[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
    pub(crate) fn set_tasks_capability(&mut self, capability: ServerTasksCapability) {
        self.tasks_capability = Some(capability);
    }

    /// Sets how long the server waits for the client to answer a request the server sends it,
    /// such as an elicitation.
    ///
    /// A request left unanswered that long fails with a timeout error.
    ///
    /// Default: 10 seconds.
    ///
    /// # Example
    /// ```
    /// use neva::App;
    /// use std::time::Duration;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_timeout(Duration::from_secs(30)));
    /// # let _ = app;
    /// ```
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets the `tracing_subscriber` reload handle that a client's `logging/setLevel` request
    /// changes the [`LoggingLevel`] through.
    ///
    /// Without one, `logging/setLevel` changes nothing.
    #[cfg_attr(
        feature = "legacy-spec",
        deprecated(
            note = "MCP server-side logging is removed in MCP 2026-07-28; this method will be removed when the legacy flag is dropped."
        )
    )]
    #[cfg(all(feature = "tracing", feature = "legacy-spec"))]
    pub fn with_logging(mut self, log_handle: Handle<LevelFilter, Registry>) -> Self {
        self.log_level = Some(log_handle);
        self
    }

    /// Sets the [`LoggingLevel`] through the handle given to
    /// [`with_logging`](Self::with_logging); without one it does nothing.
    ///
    /// # Errors
    /// if the subscriber the handle belongs to has been dropped.
    #[cfg_attr(
        feature = "legacy-spec",
        deprecated(
            note = "MCP server-side logging is removed in MCP 2026-07-28; this method will be removed when the legacy flag is dropped."
        )
    )]
    #[cfg(all(feature = "tracing", feature = "legacy-spec"))]
    pub fn set_log_level(&self, level: LoggingLevel) -> Result<(), Error> {
        if let Some(handle) = &self.log_level {
            handle
                .modify(|current| *current = level.into())
                .map_err(|e| Error::new(ErrorCode::InternalError, e.to_string()))?;
        }
        Ok(())
    }

    /// Returns current log level
    #[cfg(all(feature = "tracing", feature = "legacy-spec"))]
    pub(crate) fn log_level(&self) -> Option<LoggingLevel> {
        match &self.log_level {
            None => None,
            Some(handle) => handle.clone_current().map(|x| x.into()),
        }
    }

    /// Tracks the request with `req_id` and returns the [`CancellationToken`]
    /// for it, the one it was given already if it is tracked.
    ///
    /// The receive loop tracks a request as it reads it, and the dispatch picks
    /// that token up later; a cancel that lands in between has cancelled it.
    pub(crate) fn track_request(&self, req_id: &RequestId) -> CancellationToken {
        self.requests.entry(req_id.clone()).or_default().clone()
    }

    /// Cancels the request with `req_id` if it is present.
    ///
    /// The cancelled token stays tracked until the request completes: a
    /// request cancelled before the dispatch reached it is then found
    /// cancelled when it does, rather than tracked afresh.
    pub(crate) fn cancel_request(&self, req_id: &RequestId) {
        if let Some(token) = self.requests.get(req_id) {
            token.cancel();
        }
    }

    /// Completes the request with `req_id` if it is present
    pub(crate) fn complete_request(&self, req_id: &RequestId) {
        self.requests.remove(req_id);
    }

    /// Completes the request with `req_id` if `token` is still the one tracked
    /// for it: a request tracked under the same id since keeps its own.
    pub(crate) fn release_request(&self, req_id: &RequestId, token: &CancellationToken) {
        self.requests
            .remove_if(req_id, |_, tracked| tracked == token);
    }

    /// Returns a list of currently running tasks
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(crate) fn list_tasks(&self) -> Vec<Task> {
        self.tasks.tasks()
    }

    /// Tacks the task and returns the [`CancellationToken`] for this task
    #[cfg(feature = "tasks")]
    pub(crate) fn track_task(&self, task: Task) -> TaskHandle {
        self.tasks.track(task)
    }

    /// Cancels the task
    #[cfg(feature = "tasks")]
    pub(crate) fn cancel_task(&self, task_id: &str) -> Result<Task, Error> {
        self.tasks.cancel(task_id)
    }

    /// Retrieves the task status
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(crate) fn get_task_status(&self, task_id: &str) -> Result<Task, Error> {
        self.tasks.get_status(task_id)
    }

    /// Retrieves the full task state served by `tasks/get` (MCP 2026-07-28)
    #[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
    pub(crate) fn get_task_state(
        &self,
        task_id: &str,
    ) -> Result<crate::types::DetailedTask, Error> {
        self.tasks.get_state(task_id)
    }

    /// Delivers client answers to a task's outstanding input requests
    /// (`tasks/update`, MCP 2026-07-28)
    #[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
    pub(crate) fn update_task(
        &self,
        task_id: &str,
        responses: crate::types::mrtr::InputResponses,
    ) -> Result<(), Error> {
        self.tasks.provide_inputs(task_id, responses)
    }

    /// Awaits the task result
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(crate) async fn get_task_result(&self, task_id: &str) -> Result<TaskPayload, Error> {
        self.tasks.get_result(task_id).await
    }

    /// Adds a tool
    pub(crate) fn add_tool(&mut self, tool: Tool) -> &mut Tool {
        self.tools_capability.get_or_insert_default();

        let tool = self
            .tools
            .as_mut()
            .entry(tool.name.clone())
            .or_insert_with(|| Arc::new(tool));
        Arc::make_mut(tool)
    }

    /// Adds a resource
    pub(crate) fn add_resource(&mut self, resource: Resource) -> &mut Resource {
        self.resources_capability.get_or_insert_default();

        let resource = self
            .resources
            .as_mut()
            .entry(resource.uri.to_string())
            .or_insert_with(|| Arc::new(resource));
        Arc::make_mut(resource)
    }

    /// Adds a resource template
    pub(crate) fn add_resource_template(
        &mut self,
        template: ResourceTemplate,
        handler: RequestHandler<ReadResourceResult>,
    ) -> &mut ResourceTemplate {
        self.resources_capability.get_or_insert_default();

        let name = template.name.clone();

        self.resource_routes
            .insert(&template.uri_template, name.clone(), handler);
        let template = self
            .resources_templates
            .as_mut()
            .entry(name)
            .or_insert_with(|| Arc::new(template));
        Arc::make_mut(template)
    }

    /// Copies each resource template's roles, permissions and scopes onto the
    /// routes it registered.
    ///
    /// The route is the one place `resources/read` checks, so an ordinary
    /// template and a `ui://` resource -- which has no template -- are judged
    /// the same way, and a read never clones a template just to find its
    /// requirement. It runs at startup because the requirement is set on the
    /// `&mut ResourceTemplate` a registration hands back, after the route
    /// already exists.
    #[cfg(feature = "http-server")]
    fn require_template_claims(&mut self) {
        let templates = self.resources_templates.as_ref();
        self.resource_routes.for_each_handler_mut(&mut |route| {
            if let Some(template) = templates.get(&route.template) {
                route.required = template.required.clone();
            }
        });
    }

    /// Adds a `ui://` MCP Apps resource, returning it for further configuration.
    ///
    /// Only recorded here: the read handler and the optional listing entry are
    /// materialized in [`Self::into_runtime`], so the returned `&mut` stays
    /// live for the rest of the builder chain.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    pub(crate) fn add_ui_resource(
        &mut self,
        resource: crate::app::extension::UiResource,
    ) -> &mut crate::app::extension::UiResource {
        self.resources_capability.get_or_insert_default();

        self.ui_resources
            .entry(resource.uri().to_string())
            .or_insert(resource)
    }

    /// Whether a `ui://` URI a tool points at is something this server can
    /// actually serve -- either a recorded [`add_ui_resource`](Self::add_ui_resource)
    /// or a route that matches it (a `ui://` template, or a hand-rolled
    /// `map_resource`).
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    pub(crate) fn serves_ui_resource(&self, uri: &Uri) -> bool {
        self.ui_resources.contains_key(&**uri) || self.read_resource(uri).is_some()
    }

    /// Sets whether `ui://` resources also appear in `resources/list`. Called by
    /// the MCP Apps extension when it registers.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    pub(crate) fn set_ui_resource_listing(&mut self, list: bool) {
        self.list_ui_resources = list;
    }

    /// Turns the recorded `ui://` resources into a read route each, plus a
    /// `resources/list` entry when listing is on.
    ///
    /// Deliberately not a resource *template*: a `ui://` URI is a literal, and a
    /// literal has no business in `resources/templates/list` -- listing it there
    /// would surface exactly what [`Self::set_ui_resource_listing`] was asked to
    /// keep out of the catalogue.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    #[cfg_attr(
        not(feature = "http-server"),
        allow(unused_mut, unused_variables, reason = "the requirement is HTTP-only")
    )]
    fn register_ui_resources(&mut self) {
        use crate::types::resource::template::ResourceFunc;

        for mut resource in std::mem::take(&mut self.ui_resources).into_values() {
            let uri = resource.uri().clone();
            let contents = resource.contents();
            let handler = ResourceFunc::new(move || {
                let contents = contents.clone();
                async move { contents }
            });

            // The requirement goes on the route, where `resources/read` looks
            // for every resource -- see `require_template_claims`.
            let route = self.resource_routes.insert(&uri, uri.to_string(), handler);
            #[cfg(feature = "http-server")]
            {
                route.required = std::mem::take(&mut resource.required);
            }

            if self.list_ui_resources {
                self.resources
                    .as_mut()
                    .entry(uri.to_string())
                    .or_insert_with(|| Arc::new(resource.listing()));
            }
        }
    }

    /// Brings a `resources/read` result up to what an MCP App must look like on
    /// the wire.
    ///
    /// Two things the tool-driven flow would otherwise miss. A host takes the
    /// tool's `_meta.ui.resourceUri` straight to `resources/read`; it never sees
    /// `resources/templates/list`, where a `#[resource(ui_meta = ..)]` block and
    /// a `ui://` URI's MIME default both land.
    ///
    /// * **MIME type.** The spec makes it a MUST: a `ui://` resource is served
    ///   as [`APP_MIME_TYPE`](crate::types::APP_MIME_TYPE) and there is no other
    ///   legal value, so this is enforcement rather than an override. It matters
    ///   because the natural handler --
    ///   `TextResourceContents::new(uri, html)` -- defaults to `text/plain`, and
    ///   a host would refuse to render that.
    /// * **`_meta.ui`.** Block-level, not field-level: the spec has a host
    ///   "preferring the content item and falling back to the listing entry", so
    ///   a handler that returns its own block replaces the template's whole
    ///   rather than being merged into it.
    #[cfg(feature = "apps")]
    pub(crate) fn apply_app_defaults(&self, template: &str, result: &mut ReadResourceResult) {
        let ui = self
            .resources_templates
            .get(template)
            .and_then(|template| template.ui());

        for contents in result.contents.iter_mut() {
            if crate::types::apps::is_ui_uri(contents.uri()) {
                contents.set_mime(crate::types::APP_MIME_TYPE);
            }

            if let Some(ui) = ui.as_ref()
                && contents.ui().is_none()
            {
                contents.set_ui(ui);
            }
        }
    }

    /// Adds a prompt
    pub(crate) fn add_prompt(&mut self, prompt: Prompt) -> &mut Prompt {
        self.prompts_capability.get_or_insert_default();

        let prompt = self
            .prompts
            .as_mut()
            .entry(prompt.name.clone())
            .or_insert_with(|| Arc::new(prompt));
        Arc::make_mut(prompt)
    }

    /// Registers a middleware
    #[inline]
    pub(crate) fn add_middleware(&mut self, middleware: Middleware) {
        self.middlewares
            .get_or_insert_with(Middlewares::new)
            .add(middleware);
    }

    /// Registers a middleware as the outermost layer of the pipeline.
    #[inline]
    #[cfg(feature = "tracing")]
    pub(crate) fn add_middleware_front(&mut self, middleware: Middleware) {
        self.middlewares
            .get_or_insert_with(Middlewares::new)
            .add_front(middleware);
    }

    /// Returns a Model Context Protocol version that this server supports
    #[inline]
    pub(crate) fn protocol_ver(&self) -> &'static str {
        match self.protocol_ver {
            Some(ver) => ver,
            None => PROTOCOL_VERSIONS.last().unwrap(),
        }
    }

    /// Returns the instructions set via [`with_instructions`](Self::with_instructions).
    #[inline]
    pub(crate) fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    /// Returns current transport protocol
    pub(crate) fn transport(&mut self) -> TransportProto {
        let transport = self.proto.take();
        transport.unwrap_or_default()
    }

    /// Offers the HTTP transport every scope a tool, prompt or resource
    /// requires, which it advertises as `scopes_supported` unless scopes were
    /// configured -- see
    /// [`OAuthResourceOptions::with_scopes`](crate::transport::http::core::oauth::OAuthResourceOptions::with_scopes).
    ///
    /// Reads the collections, so it runs before the runtime freezes them.
    #[cfg(feature = "server-oauth")]
    pub(crate) fn declare_scopes(&mut self) {
        if !matches!(self.proto, Some(TransportProto::HttpServer(_))) {
            return;
        }

        let tools = self.tools.as_ref().values().map(|tool| &tool.required);
        let prompts = self
            .prompts
            .as_ref()
            .values()
            .map(|prompt| &prompt.required);

        let templates = self
            .resources_templates
            .as_ref()
            .values()
            .map(|template| &template.required);

        #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
        let templates = templates.chain(self.ui_resources.values().map(|ui| &ui.required));

        let declared = tools
            .chain(prompts)
            .chain(templates)
            .flat_map(|required| required.scopes())
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();

        if let Some(TransportProto::HttpServer(http)) = &mut self.proto {
            http.declare_scopes(declared);
        }
    }

    /// How a client would reach this server, as a `server.json` package entry
    /// names it -- or `None` when no transport has been configured yet.
    ///
    /// The HTTP case carries the URL the server answers on, which is the one
    /// thing a package entry cannot work out for itself.
    #[cfg(feature = "registry")]
    pub(crate) fn configured_transport(&self) -> Option<crate::registry::Transport> {
        match &self.proto {
            Some(TransportProto::StdIoServer(_)) => Some(crate::registry::Transport::Stdio),
            #[cfg(feature = "http-server")]
            // The label is the bind address; a manifest names where a client
            // dials, which differs for a wildcard.
            Some(TransportProto::HttpServer(http)) => {
                Some(crate::registry::Transport::streamable_http(
                    crate::registry::dial_url(http.url_label()),
                ))
            }
            _ => None,
        }
    }

    /// Returns a display label for the currently configured transport
    pub(super) fn transport_label(&self) -> String {
        match &self.proto {
            Some(TransportProto::StdIoServer(_)) => "stdio".to_owned(),
            #[cfg(feature = "http-server")]
            Some(TransportProto::HttpServer(http)) => http.url_label(),
            _ => "(none)".to_owned(),
        }
    }

    /// Returns a tool by its name, shared with the registry.
    #[inline]
    pub(crate) fn get_tool(&self, name: &str) -> Option<Arc<Tool>> {
        self.tools.get(name)
    }

    /// The `Mcp-Param-*` headers the tool `name` declares: `None` when there
    /// is no such tool or it declares none.
    #[inline]
    #[cfg(all(feature = "http-server", not(feature = "legacy-spec")))]
    pub(crate) fn tool_param_headers(
        &self,
        name: &str,
    ) -> Option<Arc<[crate::shared::param_headers::ParamHeader]>> {
        self.tools
            .read_with(name, |tool| tool.param_headers.clone())
            .flatten()
    }

    /// Reads what a caller must hold to call the tool `name` through `f`,
    /// without copying the tool.
    #[inline]
    #[cfg(feature = "http-server")]
    pub(crate) fn with_tool_requirement<R>(
        &self,
        name: &str,
        f: impl FnOnce(&crate::transport::http::core::auth::RequiredClaims) -> R,
    ) -> Option<R> {
        self.tools.read_with(name, |tool| f(&tool.required))
    }

    /// Reads what a caller must hold to get the prompt `name` through `f`,
    /// without copying the prompt.
    #[inline]
    #[cfg(feature = "http-server")]
    pub(crate) fn with_prompt_requirement<R>(
        &self,
        name: &str,
        f: impl FnOnce(&crate::transport::http::core::auth::RequiredClaims) -> R,
    ) -> Option<R> {
        self.prompts.read_with(name, |prompt| f(&prompt.required))
    }

    /// Reads what a caller must hold to read the resource at `uri` through
    /// `f`: the requirement of the route the read would take.
    #[inline]
    #[cfg(feature = "http-server")]
    pub(crate) fn with_resource_requirement<R>(
        &self,
        uri: &Uri,
        f: impl FnOnce(&crate::transport::http::core::auth::RequiredClaims) -> R,
    ) -> Option<R> {
        self.read_resource(uri).map(|(route, _)| f(&route.required))
    }

    /// Returns every tool, in name order.
    #[cfg(feature = "svir")]
    #[inline]
    pub(crate) fn all_tools(&self) -> Vec<Tool> {
        self.tools.values()
    }

    /// Returns a paginated list of available tools.
    #[inline]
    pub(crate) fn list_tools_page(
        &self,
        cursor: Option<Cursor>,
        page_size: usize,
    ) -> (Vec<Tool>, Option<Cursor>) {
        self.tools.page_values(cursor, page_size)
    }

    /// Reads a resource by its URI
    #[inline]
    pub(crate) fn read_resource(&self, uri: &Uri) -> Option<(&ResourceHandler, Box<[String]>)> {
        self.resource_routes.find(uri)
    }

    /// Returns a paginated list of available resources.
    #[inline]
    pub(crate) fn list_resources_page(
        &self,
        cursor: Option<Cursor>,
        page_size: usize,
    ) -> (Vec<Resource>, Option<Cursor>) {
        self.resources.page_values(cursor, page_size)
    }

    /// Returns a paginated list of available resource templates.
    #[inline]
    pub(crate) fn list_resource_templates_page(
        &self,
        cursor: Option<Cursor>,
        page_size: usize,
    ) -> (Vec<ResourceTemplate>, Option<Cursor>) {
        self.resources_templates.page_values(cursor, page_size)
    }

    /// Returns a prompt by its name, shared with the registry.
    #[inline]
    pub(crate) fn get_prompt(&self, name: &str) -> Option<Arc<Prompt>> {
        self.prompts.get(name)
    }

    /// Returns a paginated list of available prompts.
    #[inline]
    pub(crate) fn list_prompts_page(
        &self,
        cursor: Option<Cursor>,
        page_size: usize,
    ) -> (Vec<Prompt>, Option<Cursor>) {
        self.prompts.page_values(cursor, page_size)
    }

    /// Returns [`ToolsCapability`] if configured.
    /// If not configured but at least one [`Tool`] exists, returns [`Default`].
    /// Otherwise, returns `None`.
    pub(crate) fn tools_capability(&self) -> Option<ToolsCapability> {
        self.tools_capability.clone()
    }

    /// Returns [`ResourcesCapability`] if configured.
    /// If not configured but at least one [`Resource`] or [`ResourceTemplate`] exists, returns [`Default`].
    /// Otherwise, returns `None`.
    pub(crate) fn resources_capability(&self) -> Option<ResourcesCapability> {
        self.resources_capability.clone()
    }

    /// Returns [`PromptsCapability`] if configured.
    /// If not configured but at least one [`Prompt`] exists, returns [`Default`].
    /// Otherwise, returns `None`.
    pub(crate) fn prompts_capability(&self) -> Option<PromptsCapability> {
        self.prompts_capability.clone()
    }

    /// Returns the capabilities this server advertises, which is what a
    /// `subscriptions/listen` filter is narrowed against: a client cannot
    /// subscribe to a notification type the server never announced.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn advertised_capabilities(&self) -> crate::types::ServerCapabilities {
        crate::types::ServerCapabilities {
            tools: self.tools_capability(),
            resources: self.resources_capability(),
            prompts: self.prompts_capability(),
            ..Default::default()
        }
    }

    /// Returns the registry of live `subscriptions/listen` streams.
    #[cfg(not(feature = "legacy-spec"))]
    #[inline]
    pub(crate) fn subscriptions(&self) -> &crate::app::subscriptions::SubscriptionRegistry {
        &self.subscriptions
    }

    /// Returns the token cancelled when the server shuts down.
    #[cfg(not(feature = "legacy-spec"))]
    #[inline]
    pub(crate) fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Points long-lived requests at the token the shutdown relay ends them
    /// with -- the first phase of shutdown, ahead of the transport teardown.
    #[cfg(not(feature = "legacy-spec"))]
    #[inline]
    pub(crate) fn set_shutdown_token(&mut self, token: CancellationToken) {
        self.shutdown = token;
    }

    /// Returns the counter of messages currently inside the middleware
    /// pipeline. See [`McpOptions::in_flight`].
    #[cfg(not(feature = "legacy-spec"))]
    #[inline]
    pub(crate) fn in_flight(&self) -> Arc<AtomicUsize> {
        self.in_flight.clone()
    }

    /// Returns [`ServerTasksCapability`] if configured.
    ///
    /// Otherwise, returns `None`.
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(crate) fn tasks_capability(&self) -> Option<ServerTasksCapability> {
        self.tasks_capability.clone()
    }

    /// Returns the registered protocol extensions as a capability map
    /// (MCP 2026-07-28), or `None` when no extension is registered so the
    /// `capabilities.extensions` field is omitted on the wire.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn extensions(
        &self,
    ) -> Option<std::collections::HashMap<String, serde_json::Value>> {
        if self.extensions.is_empty() {
            None
        } else {
            Some(self.extensions.clone())
        }
    }

    /// Returns whether the server is configured to send the "notifications/resources/updated"
    #[inline]
    pub(crate) fn is_resource_subscription_supported(&self) -> bool {
        self.resources_capability
            .as_ref()
            .is_some_and(|res| res.subscribe)
    }

    /// Returns whether the server is configured to send the "notifications/resources/list_changed"
    #[inline]
    pub(crate) fn is_resource_list_changed_supported(&self) -> bool {
        self.resources_capability
            .as_ref()
            .is_some_and(|res| res.list_changed)
    }

    /// Returns whether the server is configured to send the "notifications/tools/list_changed"
    #[inline]
    pub(crate) fn is_tools_list_changed_supported(&self) -> bool {
        self.tools_capability
            .as_ref()
            .is_some_and(|tool| tool.list_changed)
    }

    /// Returns whether the server is configured to send the "notifications/prompts/list_changed"
    #[inline]
    pub(crate) fn is_prompts_list_changed_supported(&self) -> bool {
        self.prompts_capability
            .as_ref()
            .is_some_and(|prompt| prompt.list_changed)
    }

    /// Returns whether the server is configured to handle the "tasks/list" requests.
    #[inline]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(crate) fn is_tasks_list_supported(&self) -> bool {
        self.tasks_capability
            .as_ref()
            .is_some_and(|tasks| tasks.list.is_some())
    }

    /// Returns whether the server is configured to handle the "tasks/cancel" requests.
    #[inline]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(crate) fn is_tasks_cancellation_supported(&self) -> bool {
        self.tasks_capability
            .as_ref()
            .is_some_and(|tasks| tasks.cancel.is_some())
    }

    /// Returns whether the server is configured to handle the task-augmented "tools/call" requests.
    ///
    /// Under MCP 2026-07-28 the Tasks extension capability carries no
    /// per-request settings: advertising the extension at all is the
    /// declaration, and the server decides per request whether to defer.
    #[inline]
    #[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
    pub(crate) fn is_task_augmented_tool_call_supported(&self) -> bool {
        self.tasks_capability.is_some()
    }

    /// Returns whether the server is configured to handle the task-augmented "tools/call" requests.
    #[inline]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(crate) fn is_task_augmented_tool_call_supported(&self) -> bool {
        self.tasks_capability
            .as_ref()
            .and_then(|tasks| tasks.requests.as_ref())
            .and_then(|req| req.tools.as_ref())
            .is_some_and(|tools| tools.call.is_some())
    }

    /// Sets the shared secret used to encrypt/authenticate MRTR `requestState`
    /// as a single-key ring under the default kid.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn set_request_state_secret(&mut self, key: &[u8]) {
        self.request_state_keys = crate::types::mrtr::state::StateKeyring::single(key);
        self.request_state_secret_explicit = true;
    }

    /// Sets the MRTR `requestState` keyring: new blobs are sealed under
    /// `active_kid`, inbound blobs decrypt with whichever accepted key their
    /// kid segment names.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn set_request_state_keys<K, S>(
        &mut self,
        active_kid: &str,
        keys: impl IntoIterator<Item = (K, S)>,
    ) where
        K: AsRef<str>,
        S: AsRef<[u8]>,
    {
        self.request_state_keys = crate::types::mrtr::state::StateKeyring::new(active_kid, keys);
        self.request_state_secret_explicit = true;
    }

    /// Returns the MRTR `requestState` keyring (AEAD key material).
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn request_state_keys(&self) -> &crate::types::mrtr::state::StateKeyring {
        &self.request_state_keys
    }

    /// Returns whether the MRTR `requestState` secret was set explicitly
    /// (vs the ephemeral per-process default).
    ///
    /// Only compiled with `tracing`, where it backs the startup deployment
    /// warning in [`crate::App::run`]; without it the field has no reader.
    #[cfg(all(
        not(feature = "legacy-spec"),
        feature = "http-server",
        feature = "tracing"
    ))]
    pub(crate) fn request_state_secret_is_explicit(&self) -> bool {
        self.request_state_secret_explicit
    }

    /// Returns whether the configured transport is the HTTP server transport.
    #[cfg(all(
        not(feature = "legacy-spec"),
        feature = "http-server",
        feature = "tracing"
    ))]
    pub(crate) fn is_http_transport(&self) -> bool {
        matches!(self.proto, Some(TransportProto::HttpServer(_)))
    }

    /// Returns the MRTR `requestState` TTL in seconds.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn request_state_ttl_secs(&self) -> u64 {
        self.request_state_ttl_secs
    }

    /// Sets the service identity bound into MRTR `requestState`.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn set_request_state_audience(&mut self, audience: &str) {
        self.request_state_audience = Some(Box::from(audience));
    }

    /// Returns the service identity bound into MRTR `requestState`.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn request_state_audience(&self) -> Option<&str> {
        self.request_state_audience.as_deref()
    }

    /// Sets the max encoded `requestState` size in bytes.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn set_max_state_bytes(&mut self, bytes: usize) {
        self.max_state_bytes = bytes;
    }

    /// Returns the max encoded `requestState` size in bytes.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn max_state_bytes(&self) -> usize {
        self.max_state_bytes
    }

    /// Sets the MRTR final-round idempotency store.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn set_request_state_store(
        &mut self,
        store: Arc<dyn crate::app::mrtr_store::DynRequestStateStore>,
    ) {
        self.request_state_store = store;
    }

    /// Returns the MRTR final-round idempotency store.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn request_state_store(&self) -> &dyn crate::app::mrtr_store::DynRequestStateStore {
        self.request_state_store.as_ref()
    }

    /// Sets the bus carrying subscription notifications between instances.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn set_notification_bus(
        &mut self,
        bus: Arc<dyn crate::app::notification_bus::DynNotificationBus>,
    ) {
        self.notification_bus = Some(bus);
    }

    /// Returns the bus carrying subscription notifications between instances,
    /// or `None` when notifications are delivered to local subscribers only.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn notification_bus(
        &self,
    ) -> Option<&Arc<dyn crate::app::notification_bus::DynNotificationBus>> {
        self.notification_bus.as_ref()
    }

    /// Turns [`McpOptions`] into [`RuntimeMcpOptions`]
    pub(crate) fn into_runtime(mut self) -> RuntimeMcpOptions {
        // Before the collections freeze: both still read or insert into them.
        // Templates first, so the pass only sees the routes they registered.
        #[cfg(feature = "http-server")]
        self.require_template_claims();
        #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
        self.register_ui_resources();
        #[cfg(not(feature = "legacy-spec"))]
        {
            self.server_info = serde_json::to_value(&self.implementation).unwrap_or_default();
        }
        #[cfg(all(feature = "http-server", not(feature = "legacy-spec")))]
        self.tools
            .as_mut()
            .values_mut()
            .for_each(|tool| Arc::make_mut(tool).read_param_headers());
        self.tools = self.tools.into_runtime();
        self.prompts = self.prompts.into_runtime();
        self.resources = self.resources.into_runtime();
        self.resources_templates = self.resources_templates.into_runtime();
        Arc::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SDK_NAME;
    use crate::error::{Error, ErrorCode};
    use crate::types::resource::Uri;
    use crate::types::resource::template::ResourceFunc;
    use crate::types::{
        GetPromptRequestParams, PromptMessage, ReadResourceRequestParams, ResourceContents, Role,
    };
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn it_creates_default_options() {
        let options = McpOptions::default();

        assert_eq!(options.implementation.name, SDK_NAME);
        assert_eq!(options.implementation.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(options.tools.as_ref().len(), 0);
        assert_eq!(options.resources.as_ref().len(), 0);
        assert_eq!(options.resources_templates.as_ref().len(), 0);
        assert_eq!(options.prompts.as_ref().len(), 0);
        assert!(options.proto.is_none());
    }

    #[test]
    fn it_takes_none_transport_by_default() {
        let mut options = McpOptions::default();

        let transport = options.transport();

        assert!(matches!(transport, TransportProto::None));
    }

    #[test]
    fn it_sets_and_takes_stdio_transport() {
        let mut options = McpOptions::default().with_stdio();

        let transport = options.transport();

        assert!(matches!(transport, TransportProto::StdIoServer(_)));
    }

    #[test]
    fn it_sets_server_name() {
        let options = McpOptions::default().with_name("name");

        assert_eq!(options.implementation.name, "name");
    }

    #[test]
    fn it_sets_server_version() {
        let options = McpOptions::default().with_version("1");

        assert_eq!(options.implementation.version, "1");
    }

    #[tokio::test]
    async fn it_adds_and_gets_tool() {
        let mut options = McpOptions::default();

        options.add_tool(Tool::new("tool", || async { "test" }));

        let tool = options.get_tool("tool").unwrap();
        assert_eq!(tool.name, "tool");
    }

    #[tokio::test]
    async fn it_returns_tools() {
        let mut options = McpOptions::default();

        options.add_tool(Tool::new("tool", || async { "test" }));

        let (tools, next_cursor) = options.list_tools_page(None, 10);
        assert_eq!(tools.len(), 1);
        assert_eq!(next_cursor, None);
    }

    #[tokio::test]
    async fn it_returns_resources() {
        let mut options = McpOptions::default();

        options.add_resource(Resource::new("res://res", "res"));

        let (resources, next_cursor) = options.list_resources_page(None, 10);
        assert_eq!(resources.len(), 1);
        assert_eq!(next_cursor, None);
    }

    #[tokio::test]
    async fn it_adds_and_reads_resource_template() {
        let mut options = McpOptions::default();

        let handler = |uri: Uri| async move {
            ResourceContents::new(uri)
                .with_mime("text/plain")
                .with_text("some text")
        };

        options.add_resource_template(
            ResourceTemplate::new("res://res", "test"),
            ResourceFunc::new(handler),
        );

        let req = ReadResourceRequestParams {
            uri: "res://res".into(),
            meta: None,
            args: None,
        };

        let res = options.read_resource(&req.uri).unwrap();
        let res = res.0.call(req.into()).await.unwrap();
        assert_eq!(res.contents.len(), 1);
    }

    #[tokio::test]
    async fn it_adds_and_reads_a_sync_resource_template() {
        let mut options = McpOptions::default();

        // The synchronous shape: the contents are returned directly.
        let handler = |uri: Uri| {
            ResourceContents::new(uri)
                .with_mime("text/plain")
                .with_text("some text")
        };

        options.add_resource_template(
            ResourceTemplate::new("res://res", "test"),
            ResourceFunc::new(handler),
        );

        let req = ReadResourceRequestParams {
            uri: "res://res".into(),
            meta: None,
            args: None,
        };

        let res = options.read_resource(&req.uri).unwrap();
        let res = res.0.call(req.into()).await.unwrap();
        assert_eq!(res.contents.len(), 1);
    }

    #[tokio::test]
    async fn it_adds_and_reads_resource_template_with_err() {
        let mut options = McpOptions::default();

        let handler = |_: Uri| async move {
            Err::<ResourceContents, _>(Error::from(ErrorCode::RESOURCE_NOT_FOUND))
        };

        options.add_resource_template(
            ResourceTemplate::new("res://res", "test"),
            ResourceFunc::new(handler),
        );

        let req = ReadResourceRequestParams {
            uri: "res://res".into(),
            meta: None,
            args: None,
        };

        let res = options.read_resource(&req.uri).unwrap();
        let res = res.0.call(req.into()).await;
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn it_returns_resource_templates() {
        let mut options = McpOptions::default();

        let handler = |uri: Uri| async move {
            ResourceContents::new(uri)
                .with_mime("text/plain")
                .with_text("some text")
        };

        options.add_resource_template(
            ResourceTemplate::new("res://res", "test"),
            ResourceFunc::new(handler),
        );

        let (resources, next_cursor) = options.list_resource_templates_page(None, 10);
        assert_eq!(resources.len(), 1);
        assert_eq!(next_cursor, None);
    }

    #[tokio::test]
    async fn it_adds_and_gets_prompt() {
        let mut options = McpOptions::default();

        options.add_prompt(Prompt::new("test", || async { [("test", Role::User)] }));

        let prompt = options.get_prompt("test").unwrap();
        assert_eq!(prompt.name, "test");

        let req = GetPromptRequestParams {
            name: "test".into(),
            args: None,
            meta: None,
        };

        let result = prompt.call(req).await.unwrap();

        let msg = result.messages.first().unwrap();

        assert_eq!(msg.role, Role::User)
    }

    #[tokio::test]
    async fn it_adds_and_gets_a_sync_prompt() {
        let mut options = McpOptions::default();

        // The synchronous shape: the messages are returned directly.
        options.add_prompt(Prompt::new("test", |topic: String| {
            [(format!("Analyze {topic}"), Role::User)]
        }));

        let prompt = options.get_prompt("test").unwrap();
        let req = GetPromptRequestParams {
            name: "test".into(),
            args: Some(HashMap::from([("arg0".to_owned(), json!("rust"))])),
            meta: None,
        };

        let result = prompt.call(req).await.unwrap();
        let msg = result.messages.first().unwrap();

        assert_eq!(msg.role, Role::User);
        assert!(serde_json::to_string(msg).unwrap().contains("Analyze rust"));
    }

    #[tokio::test]
    async fn it_adds_and_gets_prompt_with_error() {
        let mut options = McpOptions::default();

        options.add_prompt(Prompt::new("test", || async {
            Err::<PromptMessage, _>(Error::from(ErrorCode::InternalError))
        }));

        let prompt = options.get_prompt("test").unwrap();
        assert_eq!(prompt.name, "test");

        let req = GetPromptRequestParams {
            name: "test".into(),
            args: None,
            meta: None,
        };

        let result = prompt.call(req).await;

        assert!(result.is_err())
    }

    #[tokio::test]
    async fn it_returns_prompts() {
        let mut options = McpOptions::default();

        options.add_prompt(Prompt::new("test", || async { [("test", Role::User)] }));

        let (prompts, next_cursor) = options.list_prompts_page(None, 10);
        assert_eq!(prompts.len(), 1);
        assert_eq!(next_cursor, None);
    }

    #[test]
    fn it_returns_some_tool_capabilities_if_configured() {
        let options = McpOptions::default().with_tools(|tools| tools.with_list_changed());

        let tools_capability = options.tools_capability().unwrap();

        // `listChanged` round-trips the config in both profiles: under MCP
        // 2026-07-28 a `subscriptions/listen` stream delivers it, so the
        // capability is honest again.
        assert!(tools_capability.list_changed);
    }

    #[test]
    fn it_returns_some_tool_capabilities_if_there_are_tools() {
        let mut options = McpOptions::default();
        options.add_tool(Tool::new("tool", || async { "test" }));

        let tools_capability = options.tools_capability().unwrap();

        assert!(!tools_capability.list_changed);
    }

    #[test]
    fn it_returns_none_tool_capabilities() {
        let options = McpOptions::default();

        assert!(options.tools_capability().is_none());
    }

    #[test]
    fn it_returns_some_resource_capabilities_if_configured() {
        let options = McpOptions::default().with_resources(|res| res.with_list_changed());

        let resources_capability = options.resources_capability().unwrap();

        assert!(resources_capability.list_changed);
    }

    #[test]
    fn it_returns_some_resources_capability_if_there_are_resources() {
        let mut options = McpOptions::default();
        options.add_resource(Resource::new("res", "test"));

        let resources_capability = options.resources_capability().unwrap();

        assert!(!resources_capability.list_changed);
    }

    #[test]
    fn it_returns_some_resources_capability_if_there_are_resource_templates() {
        let mut options = McpOptions::default();

        let handler = |_: Uri| async move {
            Err::<ResourceContents, _>(Error::from(ErrorCode::RESOURCE_NOT_FOUND))
        };

        options.add_resource_template(
            ResourceTemplate::new("res://test", "test"),
            ResourceFunc::new(handler),
        );

        let resources_capability = options.resources_capability().unwrap();

        assert!(!resources_capability.list_changed);
    }

    #[test]
    fn it_returns_none_resources_capability() {
        let options = McpOptions::default();

        assert!(options.resources_capability().is_none());
    }

    #[cfg(all(
        not(feature = "legacy-spec"),
        feature = "http-server",
        feature = "tracing"
    ))]
    #[test]
    fn request_state_secret_is_not_explicit_by_default() {
        let options = McpOptions::default();
        assert!(!options.request_state_secret_is_explicit());
    }

    #[cfg(all(
        not(feature = "legacy-spec"),
        feature = "http-server",
        feature = "tracing"
    ))]
    #[test]
    fn request_state_secret_is_explicit_once_set() {
        let mut options = McpOptions::default();
        options.set_request_state_secret(b"shared-secret");
        assert!(options.request_state_secret_is_explicit());
    }

    #[cfg(all(
        not(feature = "legacy-spec"),
        feature = "http-server",
        feature = "tracing"
    ))]
    #[test]
    fn request_state_keys_are_explicit_once_set() {
        let mut options = McpOptions::default();
        options.set_request_state_keys("1", [("1", b"shared-secret")]);
        assert!(options.request_state_secret_is_explicit());
    }

    #[test]
    fn it_returns_some_prompts_capability_if_configured() {
        let options = McpOptions::default().with_prompts(|prompts| prompts.with_list_changed());

        let prompts_capability = options.prompts_capability().unwrap();

        assert!(prompts_capability.list_changed);
    }

    #[test]
    fn it_returns_some_prompts_capability_if_there_are_tools() {
        let mut options = McpOptions::default();
        options.add_prompt(Prompt::new("test", || async {
            Err::<PromptMessage, _>(Error::from(ErrorCode::InternalError))
        }));

        let prompts_capability = options.prompts_capability().unwrap();

        assert!(!prompts_capability.list_changed);
    }

    #[test]
    fn it_returns_none_prompts_capability() {
        let options = McpOptions::default();

        assert!(options.prompts_capability().is_none());
    }

    #[test]
    fn it_returns_stdio_label() {
        let options = McpOptions::default().with_stdio();
        assert_eq!(options.transport_label(), "stdio");
    }

    #[test]
    fn it_returns_none_label_when_no_transport() {
        let options = McpOptions::default();
        assert_eq!(options.transport_label(), "(none)");
    }

    #[cfg(feature = "http-server-volga")]
    #[test]
    fn it_returns_http_label_when_http_transport() {
        let options = McpOptions::default().with_default_http();
        // Default HTTP: 127.0.0.1:3000/mcp
        assert_eq!(options.transport_label(), "http://127.0.0.1:3000/mcp");
    }

    /// MCP Apps: `ui://` resources are registered lazily, so these all turn on
    /// whether `into_runtime` sees the *final* state of the builder chain.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    mod apps {
        use super::*;
        use crate::app::extension::UiResource;
        use crate::types::{APP_MIME_TYPE, TextResourceContents, UiCsp, UiResourceMeta};

        fn read_params(uri: &str) -> ReadResourceRequestParams {
            ReadResourceRequestParams {
                uri: uri.into(),
                meta: None,
                args: None,
            }
        }

        #[tokio::test]
        async fn a_ui_resource_answers_resources_read_as_an_app() {
            let mut options = McpOptions::default();
            options.add_ui_resource(UiResource::new(
                "ui://clock/app.html",
                "clock",
                "<!doctype html><title>Clock</title>",
            ));

            let options = options.into_runtime();
            let params = read_params("ui://clock/app.html");
            let (handler, _) = options
                .read_resource(&params.uri)
                .expect("the read route is registered");
            let result = handler.call(params.into()).await.unwrap();

            let contents = &result.contents[0];
            assert_eq!(contents.mime(), Some(APP_MIME_TYPE));
            assert_eq!(contents.text(), Some("<!doctype html><title>Clock</title>"));
        }

        #[tokio::test]
        async fn the_content_item_carries_the_security_block() {
            let mut options = McpOptions::default();
            options
                .add_ui_resource(UiResource::new(
                    "ui://weather/app.html",
                    "weather",
                    "<html>",
                ))
                .with_csp(UiCsp::new().with_connect_domains(["https://api.example.com"]))
                .with_prefers_border(true);

            let options = options.into_runtime();
            let params = read_params("ui://weather/app.html");
            let (handler, _) = options.read_resource(&params.uri).unwrap();
            let result = handler.call(params.into()).await.unwrap();

            let ui = result.contents[0].ui().expect("a ui block");
            assert_eq!(
                ui.csp.and_then(|csp| csp.connect_domains),
                Some(vec!["https://api.example.com".to_string()])
            );
            assert_eq!(ui.prefers_border, Some(true));
        }

        #[tokio::test]
        async fn configuration_after_registration_still_reaches_the_wire() {
            // The whole reason registration is deferred: `add_ui_resource`
            // returns a `&mut` the caller keeps building on.
            let mut options = McpOptions::default();
            options.add_ui_resource(UiResource::new("ui://late/app.html", "late", "<html>"));
            options
                .ui_resources
                .get_mut("ui://late/app.html")
                .expect("recorded")
                .with_domain("late.example.com");

            let options = options.into_runtime();
            let params = read_params("ui://late/app.html");
            let (handler, _) = options.read_resource(&params.uri).unwrap();
            let result = handler.call(params.into()).await.unwrap();

            assert_eq!(
                result.contents[0].ui().and_then(|ui| ui.domain).as_deref(),
                Some("late.example.com")
            );
        }

        #[tokio::test]
        async fn ui_resources_stay_out_of_the_catalogue_by_default() {
            let mut options = McpOptions::default();
            options.add_ui_resource(UiResource::new("ui://clock/app.html", "clock", "<html>"));

            let options = options.into_runtime();

            let (resources, _) = options.list_resources_page(None, 10);
            assert!(
                resources.is_empty(),
                "the spec lets a server omit UI resources, and a template is not \
                 something a user browses"
            );
            let (templates, _) = options.list_resource_templates_page(None, 10);
            assert!(
                templates.is_empty(),
                "a literal ui:// URI is not a template either"
            );
        }

        #[tokio::test]
        async fn the_listing_switch_is_independent_of_builder_order() {
            let mut options = McpOptions::default();
            // Resource first, switch afterwards -- the reverse of the documented
            // chain, and it has to come out the same.
            options
                .add_ui_resource(UiResource::new("ui://clock/app.html", "clock", "<html>"))
                .with_title("Clock")
                .with_prefers_border(false);
            options.set_ui_resource_listing(true);

            let options = options.into_runtime();

            let (resources, _) = options.list_resources_page(None, 10);
            assert_eq!(resources.len(), 1);
            assert_eq!(resources[0].uri.to_string(), "ui://clock/app.html");
            assert_eq!(resources[0].title.as_deref(), Some("Clock"));
            assert_eq!(resources[0].mime.as_deref(), Some(APP_MIME_TYPE));
            assert_eq!(
                resources[0].ui().and_then(|ui| ui.prefers_border),
                Some(false)
            );
        }

        /// Reads `uri` the way `Context::read_resource` does: call the route's
        /// handler, then let the template's block fall back onto the contents.
        async fn read(options: McpOptions, uri: &str) -> ReadResourceResult {
            let options = options.into_runtime();
            let params = read_params(uri);
            let (handler, _) = options.read_resource(&params.uri).expect("a route");
            let mut result = handler.call(params.into()).await.expect("a result");
            options.apply_app_defaults(&handler.template, &mut result);
            result
        }

        #[tokio::test]
        async fn a_ui_read_is_served_as_an_app_whatever_the_handler_said() {
            // `TextResourceContents::new` defaults to `text/plain`, so the
            // natural handler ships a MIME type no host will render. The spec
            // makes the app type a MUST for a `ui://` resource, so this is
            // enforcement, not an override of anything legal.
            let mut options = McpOptions::default();
            options.add_resource_template(
                ResourceTemplate::new("ui://report/view", "report"),
                ResourceFunc::new(|_: Uri| async move {
                    TextResourceContents::new("ui://report/view", "<html>")
                }),
            );

            let result = read(options, "ui://report/view").await;

            assert_eq!(result.contents[0].mime(), Some(APP_MIME_TYPE));
        }

        #[tokio::test]
        async fn a_plain_resource_keeps_the_mime_its_handler_chose() {
            let mut options = McpOptions::default();
            options.add_resource_template(
                ResourceTemplate::new("res://notes/{id}", "notes"),
                ResourceFunc::new(|_: Uri| async move {
                    TextResourceContents::new("res://notes/1", "hi")
                }),
            );

            let result = read(options, "res://notes/1").await;

            assert_eq!(result.contents[0].mime(), Some("text/plain"));
        }

        #[tokio::test]
        async fn a_template_block_reaches_the_resources_read_content() {
            // What a host actually does: take the tool's `_meta.ui.resourceUri`
            // to `resources/read`. It never looks at `resources/templates/list`,
            // so a block that only lived there would be a CSP nobody enforces.
            let mut options = McpOptions::default();
            options
                .add_resource_template(
                    ResourceTemplate::new("ui://report/view", "report"),
                    ResourceFunc::new(|_: Uri| async move {
                        ResourceContents::new("ui://report/view").with_text("<html>")
                    }),
                )
                .with_ui(
                    UiResourceMeta::new()
                        .with_csp(UiCsp::new().with_resource_domains(["https://cdn.example.com"]))
                        .with_prefers_border(false),
                );

            let result = read(options, "ui://report/view").await;

            let ui = result.contents[0].ui().expect("the template's block");
            assert_eq!(
                ui.csp.and_then(|csp| csp.resource_domains),
                Some(vec!["https://cdn.example.com".to_string()])
            );
            assert_eq!(ui.prefers_border, Some(false));
        }

        #[tokio::test]
        async fn a_content_item_block_wins_whole() {
            // The spec has a host "preferring the content item and falling back
            // to the listing entry" -- precedence, not a per-field merge. A
            // handler that names its own block replaces the template's entirely,
            // `csp` included.
            let mut options = McpOptions::default();
            options
                .add_resource_template(
                    ResourceTemplate::new("ui://report/view", "report"),
                    ResourceFunc::new(|_: Uri| async move {
                        ResourceContents::new("ui://report/view")
                            .with_text("<html>")
                            .with_ui(UiResourceMeta::new().with_domain("report.example.com"))
                    }),
                )
                .with_ui(
                    UiResourceMeta::new()
                        .with_csp(UiCsp::new().with_resource_domains(["https://cdn.example.com"])),
                );

            let result = read(options, "ui://report/view").await;

            let ui = result.contents[0].ui().expect("the handler's block");
            assert_eq!(ui.domain.as_deref(), Some("report.example.com"));
            assert!(ui.csp.is_none(), "not merged field by field");
        }

        #[tokio::test]
        async fn a_template_without_a_block_stamps_nothing() {
            let mut options = McpOptions::default();
            options.add_resource_template(
                ResourceTemplate::new("res://plain/{id}", "plain"),
                ResourceFunc::new(|_: Uri| async move {
                    ResourceContents::new("res://plain/1").with_text("hi")
                }),
            );

            let result = read(options, "res://plain/1").await;

            assert!(result.contents[0].ui().is_none());
        }

        #[test]
        fn a_ui_resource_enables_the_resources_capability() {
            let mut options = McpOptions::default();
            assert!(options.resources_capability().is_none());

            options.add_ui_resource(UiResource::new("ui://clock/app.html", "clock", "<html>"));

            assert!(options.resources_capability().is_some());
        }

        #[test]
        fn serves_ui_resource_sees_both_registration_paths() {
            let mut options = McpOptions::default();
            options.add_ui_resource(UiResource::new("ui://clock/app.html", "clock", "<html>"));
            options.add_resource_template(
                ResourceTemplate::new("ui://report/{id}", "report"),
                ResourceFunc::new(|_: Uri| async move {
                    ResourceContents::new("ui://report/1").with_text("<html>")
                }),
            );

            assert!(options.serves_ui_resource(&"ui://clock/app.html".into()));
            assert!(options.serves_ui_resource(&"ui://report/7".into()));
            assert!(
                !options.serves_ui_resource(&"ui://missing/app.html".into()),
                "a tool pointing here would 404 on the host's resources/read"
            );
        }

        #[tokio::test]
        #[cfg(feature = "http-server")]
        async fn a_ui_route_never_inherits_a_same_named_template() {
            // A route is keyed to the template it was registered from, and that
            // key is how startup copies a template's roles onto its routes and
            // how `apply_app_defaults` finds a `_meta.ui` block. A `ui://`
            // resource has no template entry on purpose, so its key must be one
            // an ordinary template cannot collide with -- its URI, not its name.
            // Keyed by name, the route below would pick up `restricted`'s claims.
            let mut options = McpOptions::default();
            options.add_resource_template(
                ResourceTemplate::new("res://restricted/{id}", "clock"),
                ResourceFunc::new(|_: Uri| async move {
                    ResourceContents::new("res://restricted/1").with_text("secret")
                }),
            );
            let clock = options
                .resources_templates
                .as_mut()
                .get_mut("clock")
                .expect("registered");
            Arc::make_mut(clock).with_roles(["admin"]);
            options.add_ui_resource(UiResource::new("ui://clock/app.html", "clock", "<html>"));

            let options = options.into_runtime();
            let (handler, _) = options
                .read_resource(&"ui://clock/app.html".into())
                .expect("the read route is registered");

            assert_eq!(handler.template, "ui://clock/app.html");
            assert!(
                options.resources_templates.get(&handler.template).is_none(),
                "no template backs a ui:// route, so no claims are inherited"
            );
            assert!(
                handler.required.validate(None).is_ok(),
                "the route states no requirement of its own either"
            );
        }

        #[test]
        fn with_apps_advertises_the_extension_without_settings() {
            let options = McpOptions::default().with_apps();

            let extensions = options.extensions().expect("the extension is registered");

            assert_eq!(
                extensions.get("io.modelcontextprotocol/ui"),
                Some(&serde_json::json!({}))
            );
        }
    }
}
