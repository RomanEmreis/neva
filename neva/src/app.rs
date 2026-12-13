//! The MCP server: [`App`] and the types it is configured with.

use self::{
    context::{Context, ServerRuntime},
    options::{McpOptions, RuntimeMcpOptions},
};
use crate::app::handler::{
    CompletionHandler, FromHandlerParams, GenericHandler, HandlerParams, ListResourcesHandler,
    RequestFunc, RequestHandler,
};
use crate::error::{Error, ErrorCode};
use crate::middleware::{MwContext, Next, make_fn::make_mw};
use crate::transport::{Receiver, Sender, Transport, TransportHandle, TransportProtoSender, stdio};
use crate::types::{
    CallToolRequestParams, CallToolResponse, CompleteResult, FromHandlerArgs,
    GetPromptRequestParams, GetPromptResult, IntoResponse, ListPromptsRequestParams,
    ListPromptsResult, ListResourceTemplatesRequestParams, ListResourceTemplatesResult,
    ListResourcesRequestParams, ListResourcesResult, ListToolsRequestParams, ListToolsResult,
    Message, MessageBatch, MessageEnvelope, Prompt, PromptHandler, ReadResourceRequestParams,
    ReadResourceResult, Request, Resource, ResourceTemplate, Response, Tool, ToolHandler, Uri,
    notification::{CancelledNotificationParams, Notification},
    resource::template::{ReadResourceHandler, ResourceFunc},
};
#[cfg(feature = "legacy-spec")]
use crate::types::{InitializeRequestParams, InitializeResult};
// The subscribe/unsubscribe RPCs exist only under the legacy transport; MCP
// 2026-07-28 folds them into the `subscriptions/listen` filter, so these params
// are unused there.
#[cfg(not(feature = "legacy-spec"))]
use crate::shared;
#[cfg(not(feature = "legacy-spec"))]
use crate::types::{RequestId, SubscriptionsListenRequestParams, SubscriptionsListenResult};
#[cfg(feature = "legacy-spec")]
use crate::types::{SubscribeRequestParams, UnsubscribeRequestParams};
#[cfg(not(feature = "legacy-spec"))]
use tokio_util::sync::CancellationToken;

use self::shutdown::DEFAULT_SHUTDOWN_DRAIN;

#[cfg(not(feature = "legacy-spec"))]
use self::mrtr::{build_input_required, mrtr_should_commit, principal_of, seed_mrtr_ctx};

#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
use crate::types::Task;
#[cfg(feature = "tasks")]
use crate::types::{CancelTaskRequestParams, GetTaskRequestParams};
#[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
use crate::types::{DetailedTask, UpdateTaskRequestParams};
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
use crate::types::{
    GetTaskPayloadRequestParams, ListTasksRequestParams, ListTasksResult, TaskPayload,
    cursor::Pagination,
};
#[cfg(feature = "tasks")]
use context::ToolOrTaskResponse;

use std::{
    collections::HashMap,
    fmt::{Debug, Formatter},
    sync::Arc,
};

#[cfg(all(feature = "tracing", feature = "legacy-spec"))]
use crate::types::notification::SetLevelRequestParams;
#[cfg(feature = "tracing")]
use tracing::Instrument;
#[cfg(feature = "di")]
use volga_di::{Container, ContainerBuilder};

pub(crate) mod claims;
mod collection;
mod commands;
pub mod context;
mod dispatch;
#[cfg(not(feature = "legacy-spec"))]
pub mod extension;
mod greeter;
pub(crate) mod handler;
#[cfg(not(feature = "legacy-spec"))]
mod mrtr;
#[cfg(not(feature = "legacy-spec"))]
pub mod mrtr_store;
#[cfg(not(feature = "legacy-spec"))]
pub mod notification_bus;
pub mod options;
pub mod shutdown;
#[cfg(not(feature = "legacy-spec"))]
pub(crate) mod subscriptions;

pub use shutdown::ShutdownHandle;

const DEFAULT_PAGE_SIZE: usize = 10;

type RequestHandlers = HashMap<String, RequestHandler<Response>>;

/// An MCP server: the tools, prompts and resources it serves, and the transport it serves
/// them on.
///
/// Built with [`App::new`], configured with the `with_*` and `map_*` methods, and started with
/// [`App::run`] or [`App::run_blocking`].
///
/// # Example
/// ```no_run
/// use neva::App;
///
/// # #[tokio::main]
/// # async fn main() {
/// let mut app = App::new()
///     .with_options(|opt| opt.with_name("weather").with_stdio());
///
/// app.map_tool("forecast", |city: String| async move { format!("Sunny in {city}") })
///     .with_arg_names(["city"]);
///
/// app.run().await;
/// # }
/// ```
pub struct App {
    /// Whether to print the startup greeting banner
    greeting: bool,

    /// MCP server options
    pub(super) options: McpOptions,

    /// DI container
    #[cfg(feature = "di")]
    pub(super) container: ContainerBuilder,

    /// MCP server request handlers
    handlers: RequestHandlers,

    /// What a shutdown request arrives on, whether from an OS signal or from a
    /// [`ShutdownHandle`] the caller kept.
    shutdown: ShutdownHandle,

    /// Ceiling on the wait for live subscriptions to answer before the
    /// transport is torn down. See [`DEFAULT_SHUTDOWN_DRAIN`].
    #[cfg(not(feature = "legacy-spec"))]
    shutdown_drain: std::time::Duration,

    /// Hands the runtime to the toolboxes [`Self::with_toolbox`] gave out,
    /// once [`Self::run`] has built it. Dropped without a value if the server
    /// never gets that far, which is what tells them it is not coming.
    #[cfg(feature = "svir")]
    pub(crate) toolbox: Option<tokio::sync::watch::Sender<Option<ServerRuntime>>>,
}

impl Debug for App {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str("App { ... }")
    }
}

impl Default for App {
    /// Creates a default [`App`] with all built-in handlers registered.
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// Creates a server with the protocol's built-in requests handled and nothing to serve yet.
    ///
    /// It starts with no tools, prompts or resources and no transport, and prints the greeting
    /// banner in debug builds only (see [`with_greeting`](Self::with_greeting)). The transport
    /// is chosen with [`with_options`](Self::with_options); a server run without one logs an
    /// error and returns.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let app = App::new()
    ///     .with_options(|opt| opt.with_stdio());
    ///
    /// app.run().await;
    /// # }
    /// ```
    pub fn new() -> Self {
        let mut app = Self {
            greeting: cfg!(debug_assertions),
            options: McpOptions::default(),
            handlers: HashMap::new(),
            #[cfg(feature = "di")]
            container: ContainerBuilder::new(),
            shutdown: ShutdownHandle::new(),
            #[cfg(not(feature = "legacy-spec"))]
            shutdown_drain: DEFAULT_SHUTDOWN_DRAIN,
            #[cfg(feature = "svir")]
            toolbox: None,
        };

        #[cfg(feature = "legacy-spec")]
        app.map_handler(crate::commands::INIT, Self::init);
        #[cfg(not(feature = "legacy-spec"))]
        app.map_handler(crate::commands::DISCOVER, Self::discover);
        app.map_handler(
            crate::types::completion::commands::COMPLETE,
            Self::completion,
        );

        app.map_handler(crate::types::tool::commands::LIST, Self::tools);
        app.map_handler(crate::types::tool::commands::CALL, Self::tool);

        app.map_handler(crate::types::resource::commands::LIST, Self::resources);
        app.map_handler(
            crate::types::resource::commands::TEMPLATES_LIST,
            Self::resource_templates,
        );
        app.map_handler(crate::types::resource::commands::READ, Self::resource);
        // MCP 2026-07-28 folds `resources/subscribe` into the
        // `subscriptions/listen` filter: a per-resource subscription is a URI
        // in `notifications.resourceSubscriptions`, scoped to that stream. The
        // two RPCs stay legacy-only.
        #[cfg(feature = "legacy-spec")]
        {
            app.map_handler(
                crate::types::resource::commands::SUBSCRIBE,
                Self::resource_subscribe,
            );
            app.map_handler(
                crate::types::resource::commands::UNSUBSCRIBE,
                Self::resource_unsubscribe,
            );
        }
        #[cfg(not(feature = "legacy-spec"))]
        app.map_handler(
            crate::types::subscription::commands::LISTEN,
            Self::subscriptions_listen,
        );

        app.map_handler(crate::types::prompt::commands::LIST, Self::prompts);
        app.map_handler(crate::types::prompt::commands::GET, Self::prompt);

        #[cfg(feature = "tasks")]
        {
            use crate::types::task::commands;
            app.map_handler(commands::GET, Self::task);
            app.map_handler(commands::CANCEL, Self::cancel_task);
            #[cfg(not(feature = "legacy-spec"))]
            app.map_handler(commands::UPDATE, Self::update_task);
            #[cfg(feature = "legacy-spec")]
            {
                app.map_handler(commands::LIST, Self::tasks);
                app.map_handler(commands::RESULT, Self::task_result);
            }
        }

        #[cfg(feature = "legacy-spec")]
        app.map_handler(crate::commands::PING, Self::ping);

        #[cfg(all(feature = "tracing", feature = "legacy-spec"))]
        app.map_handler(
            crate::types::notification::commands::SET_LOG_LEVEL,
            Self::set_log_level,
        );

        app
    }

    /// Runs the server on a multi-threaded Tokio runtime of its own, blocking the calling thread
    /// until the server stops.
    ///
    /// For a program that has no Tokio runtime; one that has uses [`App::run`] instead. If the
    /// runtime cannot be built, the error is logged and the method returns.
    ///
    /// # Panics
    /// if it is called from inside a Tokio runtime, such as an `#[tokio::main]` function.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # fn main() {
    /// let mut app = App::new();
    ///
    /// // configure tools, resources, prompts
    ///
    /// app.run_blocking()
    /// # }
    /// ```
    pub fn run_blocking(self) {
        if tokio::runtime::Handle::try_current().is_ok() {
            panic!(
                "`App::run_blocking()` cannot be called inside an existing Tokio runtime. Use `run().await` instead."
            );
        }

        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(err) => {
                crate::shared::diagnostic!(ERROR, "failed to start the runtime: {err:#}");
                return;
            }
        };

        runtime.block_on(async { self.run().await });
    }

    /// Takes a handle that stops this server without an OS signal.
    ///
    /// The handle composes with the signal handler rather than replacing it:
    /// whichever fires first shuts the server down, so a server built this way
    /// still stops on Ctrl+C.
    ///
    /// Await [`run`](Self::run) to know the server actually finished: this
    /// only requests the stop.
    #[cfg_attr(
        not(feature = "legacy-spec"),
        doc = "
Under MCP 2026-07-28 that gap is where live `subscriptions/listen` streams get
answered, bounded by [`with_shutdown_drain`](Self::with_shutdown_drain)."
    )]
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let (app, shutdown) = App::new().with_shutdown();
    /// let server = tokio::spawn(app.run());
    ///
    /// shutdown.shutdown();
    /// server.await.expect("the server task panicked");
    /// # }
    /// ```
    pub fn with_shutdown(self) -> (Self, ShutdownHandle) {
        let handle = self.shutdown.clone();
        (self, handle)
    }

    /// Stops this server on a [`ShutdownHandle`] the caller already has --
    /// one signal shared with the rest of a larger service, rather than one
    /// this server hands out.
    ///
    /// Composes with the OS signal handler exactly as
    /// [`with_shutdown`](Self::with_shutdown) does.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, app::ShutdownHandle};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let shutdown = ShutdownHandle::new();
    /// let app = App::new().with_shutdown_signal(shutdown.clone());
    ///
    /// let server = tokio::spawn(app.run());
    /// shutdown.shutdown();
    /// server.await.expect("the server task panicked");
    /// # }
    /// ```
    pub fn with_shutdown_signal(mut self, handle: ShutdownHandle) -> Self {
        self.shutdown = handle;
        self
    }

    /// Caps how long shutdown waits for live `subscriptions/listen` streams to
    /// answer, and then for the transport writers to put those answers on the
    /// wire, before the server goes down anyway.
    ///
    /// This is a ceiling, not a delay: the first wait ends the moment the last
    /// result is queued and is skipped outright when no subscription is open,
    /// and the second ends as soon as the writers run dry. One budget covers
    /// both -- it starts when the shutdown request arrives -- and what is
    /// still writing when it runs out is stopped rather than left running on
    /// whatever runtime outlives the server. Raise it for a server whose
    /// subscriptions have deep buffers to flush; `Duration::ZERO` opts out and
    /// restores an abrupt close.
    ///
    /// The same budget bounds a stdio server whose client closes its stdin: it
    /// starts running then and covers the wait for the requests already read,
    /// then the writers.
    ///
    /// Default: 2 seconds.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(not(feature = "legacy-spec"))] {
    /// use neva::App;
    /// use std::time::Duration;
    ///
    /// let app = App::new()
    ///     .with_shutdown_drain(Duration::from_secs(5));
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_shutdown_drain(mut self, drain: std::time::Duration) -> Self {
        self.shutdown_drain = drain;
        self
    }

    /// The budget [`Self::run`]'s teardown is bounded by, for
    /// [`testing`](crate::testing) to wait on.
    #[cfg(feature = "testing")]
    pub(crate) fn shutdown_drain(&self) -> std::time::Duration {
        #[cfg(not(feature = "legacy-spec"))]
        {
            self.shutdown_drain
        }
        #[cfg(feature = "legacy-spec")]
        {
            DEFAULT_SHUTDOWN_DRAIN
        }
    }

    /// Runs the server until it stops.
    ///
    /// Returns once the server has stopped -- on an OS signal, on a
    /// [`ShutdownHandle`], on a transport that failed under it, or, over stdio,
    /// once its input closes and the requests it had already read are
    /// answered. Stopping includes the transport finishing what was already
    /// queued, so a caller that drops its runtime the moment this returns does
    /// not abandon a write half-done, and whatever has not finished by the end
    /// of the budget is stopped, so nothing writes on afterwards either.
    #[cfg_attr(
        not(feature = "legacy-spec"),
        doc = "
That wait, and the waits for live `subscriptions/listen` streams and for the
requests read before stdin closed to be answered, are bounded by
[`with_shutdown_drain`](Self::with_shutdown_drain)."
    )]
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// // configure tools, resources, prompts
    ///
    /// app.run().await;
    /// # }
    /// ```
    pub async fn run(mut self) {
        self.prepare();

        // ORDERING CONSTRAINT: must execute after register_methods() so macro-registered
        // tools/prompts are present; must execute before self.options.transport() consumes
        // `proto` and before ServerRuntime::new() transitions collections to Runtime state
        // (Collection::as_ref() panics if called in Runtime state).
        if self.greeting {
            let transport_label = self.options.transport_label();
            let tools: Vec<String> = self.options.tools.as_ref().keys().cloned().collect();
            let prompts: Vec<String> = self.options.prompts.as_ref().keys().cloned().collect();
            let resource_templates: Vec<String> = self
                .options
                .resources_templates
                .as_ref()
                .keys()
                .cloned()
                .collect();

            greeter::Greeter {
                server_name: &self.options.implementation.name,
                server_version: &self.options.implementation.version,
                neva_version: env!("CARGO_PKG_VERSION"),
                transport_label: &transport_label,
                tools: &tools,
                prompts: &prompts,
                resource_templates: &resource_templates,
                use_color: std::env::var_os("NO_COLOR").is_none(),
            }
            .print();
        }

        // Multi-instance footgun guard: under the stateless 2026-07-28 HTTP transport an
        // MRTR retry can land on a different instance than the one that issued
        // the `requestState`. With the default ephemeral per-process secret that
        // retry fails `requestState` decryption/verification, which is a silent
        // prod failure. Warn at startup unless a shared secret was set explicitly.
        #[cfg(all(
            not(feature = "legacy-spec"),
            feature = "http-server",
            feature = "tracing"
        ))]
        if self.options.is_http_transport() && !self.options.request_state_secret_is_explicit() {
            tracing::warn!(
                "MRTR requestState is encrypted with an ephemeral per-process key. \
                 Multi-instance HTTP deployments MUST call \
                 App::with_request_state_secret(...) with a shared secret, or a \
                 retry routed to another instance will fail requestState \
                 verification."
            );
        }

        self.compose_pipeline();

        // Read before `self.options` moves into the runtime below.
        let greeted = self.greeting;

        // How long the teardown gets, in total: the subscriptions answering
        // and then the writers putting those answers on the wire. Read here
        // because `self.options` moves into the runtime below.
        #[cfg(not(feature = "legacy-spec"))]
        let drain_budget = self.shutdown_drain;
        #[cfg(feature = "legacy-spec")]
        let drain_budget = DEFAULT_SHUTDOWN_DRAIN;

        // Stamped by the relay when a shutdown request arrives, so the wait at
        // the end of this function spends what is left of the budget rather
        // than starting it over.
        let drain_deadline = shutdown::DrainDeadline::default();

        // Before the transport is taken out to start, and while the collections
        // can still be read: they are what `scopes_supported` is derived from.
        #[cfg(feature = "server-oauth")]
        self.options.declare_scopes();

        let mut transport = self.options.transport();
        // Bound to the registry below, once the runtime holds it. The HTTP
        // transport does not take a request until then.
        #[cfg(feature = "http-server")]
        let scope_gate = transport.scope_gate();
        // Two halves: the token that stops the transport, and the signal its
        // writers raise once they have drained. This loop breaks on the first;
        // returning waits on the second.
        let TransportHandle {
            token: cancellation_token,
            drained,
        } = match transport.start() {
            Ok(handle) => handle,
            Err(err) => {
                crate::shared::diagnostic!(ERROR, "failed to start the transport: {err:#}");
                return;
            }
        };

        // Shutdown arrives here -- from an OS signal, or from a
        // `ShutdownHandle` the caller kept -- and is relayed to the transport
        // rather than being the transport's own token. What happens in between
        // is the drain, below.
        let shutdown = self.shutdown.token();
        let signals = self.wait_for_shutdown_signal(shutdown.clone());

        // Long-lived requests (`subscriptions/listen`) end one phase ahead of
        // the transport: they watch a token of their own, so their
        // graceful-close results are produced while the writers are still
        // reading. Sharing one token is what made those results race a channel
        // whose reader had already gone.
        #[cfg(not(feature = "legacy-spec"))]
        let subscriptions_token = CancellationToken::new();
        #[cfg(not(feature = "legacy-spec"))]
        self.options.set_shutdown_token(subscriptions_token.clone());

        #[cfg(not(feature = "legacy-spec"))]
        Self::relay_shutdown(
            shutdown,
            subscriptions_token.clone(),
            cancellation_token.clone(),
            self.options.subscriptions().clone(),
            self.options.in_flight(),
            drain_budget,
            drain_deadline.clone(),
        );
        #[cfg(feature = "legacy-spec")]
        Self::relay_shutdown(
            shutdown,
            cancellation_token.clone(),
            drain_budget,
            drain_deadline.clone(),
        );

        // With a notification bus installed, every subscribable notification --
        // this instance's own included -- comes back through the bus, and this
        // task is what turns it into a delivery to the subscribers this
        // instance holds. Subscribing happens here rather than inside the
        // spawned task so the stream exists before the transport accepts its
        // first request.
        #[cfg(not(feature = "legacy-spec"))]
        if let Some(bus) = self.options.notification_bus() {
            let mut stream = bus.subscribe();
            let subscriptions = self.options.subscriptions().clone();
            let token = cancellation_token.clone();

            tokio::spawn(async move {
                use futures_util::StreamExt;
                loop {
                    tokio::select! {
                        biased;
                        _ = token.cancelled() => break,
                        next = stream.next() => match next {
                            Some(notification) => {
                                subscriptions
                                    .broadcast(notification.method(), notification.params());
                            }
                            // A bus that ends its stream stops delivery for
                            // good; an implementation able to reconnect is
                            // expected to do so without ending it.
                            None => {
                                #[cfg(feature = "tracing")]
                                tracing::warn!(
                                    logger = "neva",
                                    "the notification bus ended its stream: cross-instance \
                                     subscription notifications will no longer be delivered"
                                );
                                break;
                            }
                        },
                    }
                }
            });
        }

        let (sender, mut receiver) = transport.split();
        #[cfg(feature = "svir")]
        let toolbox = self.toolbox.take();
        let runtime = self.build_runtime(sender);
        #[cfg(feature = "http-server")]
        if let Some(gate) = scope_gate {
            gate.bind(runtime.options());
        }
        #[cfg(feature = "svir")]
        if let Some(toolbox) = toolbox {
            toolbox.send_replace(Some(runtime.clone()));
        }
        // The handlers dispatched below, for the wait once our input closes.
        let handlers = tokio_util::task::TaskTracker::new();
        let input_closed = loop {
            tokio::select! {
                biased;
                _ = cancellation_token.cancelled() => break false,
                msg = receiver.recv() => {
                    match msg {
                        Ok(msg) => {
                            // Taken here, on the accepting task, and not inside
                            // the spawned future: spawning only queues that
                            // future, so a guard created in it does not
                            // exist until the runtime first polls it. Shutdown
                            // landing in between would see no listen owed and
                            // skip the drain for one it had already accepted.
                            #[cfg(not(feature = "legacy-spec"))]
                            let arriving = dispatch::opens_subscription(&msg)
                                .then(|| runtime.options().subscriptions().arriving());

                            let runtime = runtime.clone();
                            let read = dispatch::ReadRequest::register(&msg, runtime.options());
                            match msg {
                                Message::Batch(batch) => {
                                    handlers.spawn(async move {
                                        #[cfg(not(feature = "legacy-spec"))]
                                        let _arriving = arriving;
                                        let _read = read;
                                        Self::execute_batch(batch, runtime).await;
                                    });
                                },
                                msg => {
                                    handlers.spawn(async move {
                                        #[cfg(not(feature = "legacy-spec"))]
                                        let _arriving = arriving;
                                        let _read = read;
                                        Self::execute(msg, runtime).await;
                                    });
                                }
                            }
                        },
                        // A stdio client closing our input: its request to
                        // stop, not a transport failing under us.
                        Err(err) if stdio::is_end_of_stream(&err) => break true,
                        Err(_err) => {
                            #[cfg(feature = "tracing")]
                            tracing::error!("Error handling message: {:?}", _err);
                            break false;
                        }
                    }
                }
            }
        };

        // A client that closed our input still reads our output, so what it
        // sent first is answered, within the shutdown budget, stamped here as
        // the relay stamps it for a shutdown request. A shutdown arriving
        // meanwhile ends the wait.
        if input_closed {
            let _ = drain_deadline.set(std::time::Instant::now() + drain_budget);
            // Live subscriptions end as on shutdown, so they answer too.
            #[cfg(not(feature = "legacy-spec"))]
            subscriptions_token.cancel();
            handlers.close();
            let remaining = shutdown::remaining_drain(&drain_deadline, drain_budget);
            tokio::select! {
                _answered = tokio::time::timeout(remaining, handlers.wait()) => {
                    #[cfg(feature = "tracing")]
                    if _answered.is_err() {
                        tracing::warn!(
                            logger = "neva",
                            "the requests read before stdin closed were not all \
                             answered within {remaining:?}: those still running \
                             go unanswered"
                        );
                    }
                }
                _ = cancellation_token.cancelled() => {}
            }
        }

        // Breaking out of the loop ends this server either way: a shutdown
        // that reached its last phase already cancelled this, and a transport
        // that ended under us -- failed, or its input closed -- needs it
        // cancelled now so its writers stop rather than linger on a server
        // that is gone. Nor does the signal watcher outlive it (#178).
        cancellation_token.cancel();
        signals.abort();

        // The writers observe that same token and drain what is already queued
        // before they exit -- the graceful-close result of a
        // `subscriptions/listen` stream is written into exactly that window.
        // Awaiting them here is what keeps `run_blocking` from dropping its
        // runtime, and with it the writers, mid-drain.
        //
        // What is left of the budget, not a second helping of it: the relay
        // stamped the deadline when the shutdown request arrived, or the loop
        // above when our input closed, and the wait for the subscriptions or
        // the handlers to answer has already spent part of it. An unstamped
        // deadline means neither came -- the transport failed under us -- and
        // nothing has been spent.
        let remaining = shutdown::remaining_drain(&drain_deadline, drain_budget);
        let _drained_in_time = drained.wait_or_abort(remaining).await;
        #[cfg(feature = "tracing")]
        if !_drained_in_time {
            tracing::warn!(
                logger = "neva",
                "the transport writers did not finish within {remaining:?} and \
                 were stopped: messages queued at shutdown may not have \
                 reached the wire"
            );
        }

        // Closes what the banner opened. Only for a greeted server: one that
        // asked for no banner asked for a quiet terminal.
        if greeted {
            greeter::print_farewell(std::env::var_os("NO_COLOR").is_none());
        }
    }

    /// Everything a runtime is built from that is not there until now: the
    /// handlers the macros registered, and the checks on all of them.
    ///
    /// The first step of [`Self::run`], and of anything else that builds a
    /// runtime: whatever reads the collections -- the greeting, the
    /// validation -- has to come after the macro registration.
    pub(crate) fn prepare(&mut self) {
        #[cfg(feature = "macros")]
        self.register_methods();

        // Must follow register_methods() for the same reason the greeting does:
        // macro-registered tools are not in the collection before it.
        self.validate_arg_names();
        #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
        self.validate_ui_resources();
    }

    /// Closes the middleware pipeline every message runs through: the tracing
    /// span outermost, the dispatcher innermost.
    ///
    /// The request tracing span must wrap the whole composed pipeline -- user
    /// `wrap` middleware included -- so log events they emit around
    /// `next(ctx)` stay inside the span and see the request-scoped level.
    /// Prepending makes it the outermost layer; the terminal dispatcher
    /// (`message_middleware`) stays innermost.
    pub(crate) fn compose_pipeline(&mut self) {
        #[cfg(feature = "tracing")]
        self.options
            .add_middleware_front(make_mw(Self::tracing_middleware));
        self.options
            .add_middleware(make_mw(Self::message_middleware));
    }

    /// The runtime every message is executed on, answering through `sender`.
    ///
    /// Moves the collections into their runtime state, after which they can
    /// no longer be read synchronously: [`Self::prepare`] and anything else
    /// that does so comes first.
    pub(crate) fn build_runtime(self, sender: TransportProtoSender) -> ServerRuntime {
        ServerRuntime::new(
            sender,
            self.options,
            self.handlers,
            #[cfg(feature = "di")]
            self.container.build(),
        )
    }

    /// Sets the shared secret used to encrypt and authenticate MRTR
    /// `requestState` (MCP 2026-07-28).
    ///
    /// The blob is sealed with ChaCha20-Poly1305 (AEAD) using a key derived from
    /// this secret, so the payload -- including any values a handler caches via
    /// [`Context::memo`](crate::Context::memo) -- is confidential as well as
    /// tamper-evident.
    ///
    /// **Multi-instance stateless deployments MUST set this to a shared
    /// secret** -- otherwise a retry that lands on a different instance fails to
    /// decrypt the `requestState`. If unset, an ephemeral per-process key is
    /// used (fine for single-instance / development).
    ///
    /// This is the single-key shorthand (kid `"0"`); for key rotation use
    /// [`with_request_state_keys`](Self::with_request_state_keys).
    ///
    /// Because the state is sealed rather than signed, this value protects the
    /// *confidentiality* of memoized values, not just their integrity -- treat
    /// it as a secret. See the [state codec docs](crate::types::mrtr) for why
    /// MRTR encrypts instead of signing.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(not(feature = "legacy-spec"))] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_request_state_secret(b"shared-secret");
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_request_state_secret(mut self, secret: impl AsRef<[u8]>) -> Self {
        self.options.set_request_state_secret(secret.as_ref());
        self
    }

    /// Sets the keyring used to encrypt and authenticate MRTR `requestState`,
    /// enabling zero-downtime key rotation (MCP 2026-07-28).
    ///
    /// New blobs are sealed with the key `active_kid` names and carry the kid
    /// on the wire (`v1.{kid}....`); an inbound blob is decrypted with whichever
    /// accepted key its kid segment names. To rotate: ship the new key as
    /// *accepted* on every instance first, then flip `active_kid` to it --
    /// states minted under the old kid keep verifying until their TTL lapses,
    /// after which the old key can be dropped.
    ///
    /// `active_kid` must name one of `keys` (encoding fails otherwise), be
    /// non-empty and contain no `'.'` (the wire segment separator).
    /// [`with_request_state_secret`](Self::with_request_state_secret) is the
    /// single-key shorthand (kid `"0"`).
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(not(feature = "legacy-spec"))] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_request_state_keys("2", [
    ///         ("2", b"new-shared-secret".as_slice()),
    ///         ("1", b"old-shared-secret".as_slice()),
    ///     ]);
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_request_state_keys<K, S>(
        mut self,
        active_kid: impl AsRef<str>,
        keys: impl IntoIterator<Item = (K, S)>,
    ) -> Self
    where
        K: AsRef<str>,
        S: AsRef<[u8]>,
    {
        self.options
            .set_request_state_keys(active_kid.as_ref(), keys);
        self
    }

    /// Binds MRTR `requestState` to this service's identity, so a state minted
    /// for one service cannot be replayed against another
    /// (MCP 2026-07-28).
    ///
    /// The sealed state already carries a binding to the request that produced
    /// it and to the authenticated principal, but neither says which *service*
    /// minted it. That only matters where more than one can decrypt it -- which
    /// is exactly what a fleet sharing one
    /// [`with_request_state_secret`](Self::with_request_state_secret) is: give
    /// two services a method and parameters they both serve, and a state minted
    /// by one is a state the other accepts, mid-flow, with its answers already
    /// sealed in.
    ///
    /// Set it to whatever names this service and nothing else -- its canonical
    /// resource URI, the value `OAuthResourceOptions::with_resource` carries,
    /// is the natural one. It has to be **identical on every instance of the same
    /// service**, since a retry may land on any of them; a value that varies
    /// per instance rejects every retry that moves.
    ///
    /// Unset, states are minted and demanded without an audience -- and a state
    /// carrying one is refused just as firmly, so the guard cannot be shed by
    /// omitting it.
    ///
    /// An audience-bound state is sealed under a wire version that a binary
    /// predating this option refuses. States in flight when the option is turned
    /// on are rejected too; they lapse within the `requestState` TTL (5 minutes),
    /// and the client's next round mints one under the new binding.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(not(feature = "legacy-spec"))] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_request_state_secret(b"shared-secret")
    ///     .with_request_state_audience("https://weather.example.com/mcp");
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_request_state_audience(mut self, audience: impl AsRef<str>) -> Self {
        self.options.set_request_state_audience(audience.as_ref());
        self
    }

    /// Sets the maximum encoded `requestState` size in bytes (MCP 2026-07-28).
    ///
    /// A round that would emit a larger state is answered with an error result
    /// instead.
    ///
    /// Defaults to 8 KiB. Lower it to push handlers toward [`crate::Context::once`]
    /// (key-only) over [`crate::Context::memo`] (serialized value); raise it for
    /// memo-heavy flows.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(not(feature = "legacy-spec"))] {
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_max_state_bytes(16 * 1024);
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_max_state_bytes(mut self, bytes: usize) -> Self {
        self.options.set_max_state_bytes(bytes);
        self
    }

    /// Sets the store backing MRTR final-round idempotency
    /// (MCP 2026-07-28).
    ///
    /// When the final round of an MRTR flow commits but its HTTP response is
    /// lost, the client retries the same `requestState`; the store lets the
    /// server return the already-computed response instead of re-running the
    /// handler (and its [`Context::on_commit`](crate::Context::on_commit) /
    /// [`Context::once`](crate::Context::once) side effects) a second time.
    ///
    /// Defaults to a per-process
    /// [`InMemoryStateStore`](crate::app::mrtr_store::InMemoryStateStore).
    /// **Multi-instance stateless deployments should set a shared store** (e.g.
    /// Redis) so a retry routed to another instance still sees the committed
    /// result -- the same constraint as
    /// [`with_request_state_secret`](Self::with_request_state_secret).
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(not(feature = "legacy-spec"))] {
    /// use neva::App;
    /// use neva::app::mrtr_store::InMemoryStateStore;
    ///
    /// let app = App::new()
    ///     .with_request_state_store(InMemoryStateStore::new());
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_request_state_store(
        mut self,
        store: impl crate::app::mrtr_store::RequestStateStore + 'static,
    ) -> Self {
        self.options
            .set_request_state_store(std::sync::Arc::new(store));
        self
    }

    /// Sets the bus that carries subscription notifications between instances
    /// of this server (MCP 2026-07-28).
    ///
    /// A `subscriptions/listen` stream is a socket held open by one process,
    /// and the stateless transport pins nothing to an instance, so the
    /// subscriber and the request that mutates the server routinely land on
    /// different ones. With a bus installed, a notification produced anywhere
    /// reaches the subscribers everywhere: each instance publishes what it
    /// produces and delivers what it receives to the streams it holds.
    ///
    /// Defaults to no bus at all -- notifications go straight to this
    /// instance's own subscribers, which is what a single-instance server
    /// wants and costs nothing. **Multi-instance deployments serving
    /// subscriptions should set one** (e.g. Redis pub/sub), the same
    /// constraint as
    /// [`with_request_state_store`](Self::with_request_state_store).
    ///
    /// Read [`NotificationBus`](crate::app::notification_bus::NotificationBus)
    /// before implementing one: the contract requires that `subscribe` echo
    /// this instance's own publishes back to it.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(not(feature = "legacy-spec"))] {
    /// # use neva::app::notification_bus::{BusNotification, NotificationBus};
    /// # use neva::shared::Stream;
    /// # struct RedisBus;
    /// # impl NotificationBus for RedisBus {
    /// #     async fn publish(&self, _: BusNotification) {}
    /// #     fn subscribe(&self) -> impl Stream<Item = BusNotification> + Send + 'static {
    /// #         futures_util::stream::empty()
    /// #     }
    /// # }
    /// use neva::App;
    ///
    /// let app = App::new()
    ///     .with_notification_bus(RedisBus);
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_notification_bus(
        mut self,
        bus: impl crate::app::notification_bus::NotificationBus + 'static,
    ) -> Self {
        self.options.set_notification_bus(std::sync::Arc::new(bus));
        self
    }

    /// Registers a protocol [`Extension`](crate::app::extension::Extension)
    /// (MCP 2026-07-28).
    ///
    /// Records the extension's capability under its reverse-DNS id (surfaced by
    /// `server/discover` under `capabilities.extensions`) and lets it register
    /// its request handlers. This is the generic entry point for extensions;
    /// the built-in Tasks extension is also reachable through `with_tasks`.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(all(not(feature = "legacy-spec"), feature = "tasks"))] {
    /// use neva::App;
    /// use neva::app::extension::TasksExtension;
    /// use neva::types::ServerTasksCapability;
    /// let app = App::new()
    ///     .with_extension(TasksExtension::new(ServerTasksCapability::default()));
    /// # }
    /// ```
    #[cfg(not(feature = "legacy-spec"))]
    pub fn with_extension<E: crate::app::extension::Extension>(mut self, ext: E) -> Self {
        self.options.register_extension(ext.id(), ext.capability());
        ext.register(&mut self);
        self
    }

    /// Turns the greeting banner on, in release builds too.
    ///
    /// The banner is printed when the server starts and lists the transport, tools, prompts
    /// and resources. By default it is on in debug builds and off in release builds.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # fn main() {
    /// let app = App::new().with_greeting();
    /// # }
    /// ```
    pub fn with_greeting(mut self) -> Self {
        self.greeting = true;
        self
    }

    /// Turns the greeting banner off, in debug builds too.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # fn main() {
    /// let app = App::new().without_greeting();
    /// # }
    /// ```
    pub fn without_greeting(mut self) -> Self {
        self.greeting = false;
        self
    }

    /// Configures the server's [`McpOptions`]: its transport, name and version, instructions,
    /// capabilities and timeouts.
    ///
    /// `config` takes the current options and returns them changed, so several calls add up.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    /// use std::time::Duration;
    ///
    /// let app = App::new()
    ///     .with_options(|opt| opt
    ///         .with_name("weather")
    ///         .with_version("1.0.0")
    ///         .with_instructions("Ask for the forecast of a city.")
    ///         .with_timeout(Duration::from_secs(30)));
    /// ```
    pub fn with_options<F>(mut self, config: F) -> Self
    where
        F: FnOnce(McpOptions) -> McpOptions,
    {
        self.options = config(self.options);
        self
    }

    /// Registers `handler` for the JSON-RPC method `name`.
    ///
    /// It replaces the handler already registered for that method, a built-in one included. A
    /// request for a method nothing handles is answered with a "method not found" error.
    ///
    /// The handler may return its value directly instead of a future -- any
    /// [`IntoResponse`] will do; see [`crate::marker::Immediate`].
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// app.map_handler("ping", || async {
    ///     "pong"
    /// });
    ///
    /// # app.run().await;
    /// # }
    /// ```
    pub fn map_handler<F, R, Args, M>(&mut self, name: impl Into<String>, handler: F) -> &mut Self
    where
        F: GenericHandler<Args, M, Output = R>,
        R: IntoResponse + Send + 'static,
        Args: FromHandlerParams + Send + Sync + 'static,
        M: 'static,
    {
        let handler = RequestFunc::new(handler);
        self.handlers.insert(name.into(), handler);
        self
    }

    /// Fails startup when a registered tool or prompt and its handler disagree
    /// about the arguments.
    ///
    /// Such a primitive cannot be called successfully by anyone, so it is a
    /// registration mistake worth reporting before the server starts serving
    /// rather than on a peer's first call. See [`Tool::arg_name_conflict`] and
    /// [`Prompt::arg_name_conflict`].
    fn validate_arg_names(&self) {
        let conflict = self
            .options
            .tools
            .as_ref()
            .values()
            .map(Arc::as_ref)
            .find_map(Tool::arg_name_conflict)
            .or_else(|| {
                self.options
                    .prompts
                    .as_ref()
                    .values()
                    .map(Arc::as_ref)
                    .find_map(Prompt::arg_name_conflict)
            });

        if let Some(conflict) = conflict {
            panic!("{conflict}");
        }
    }

    /// Warns when a UI-bound tool names a `ui://` resource the host will not be
    /// able to fetch.
    ///
    /// A host reads `_meta.ui.resourceUri` and passes it to `resources/read`
    /// **verbatim**, so two registration mistakes only surface there: a URI
    /// nothing on this server answers, and a URI carrying a template segment,
    /// which is read as the literal `{name}` rather than substituted from the
    /// tool call. Neither is fatal -- the tool still returns its `content`,
    /// which is the text-only path every MCP Apps tool has to work on anyway --
    /// so both warn rather than failing startup.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    fn validate_ui_resources(&self) {
        for (tool, uri, complaint) in self.ui_resource_problems() {
            // A diagnostic a build without a subscriber still gets, like the
            // runtime-start failure above: this one is a promise.
            crate::shared::diagnostic!(
                WARN,
                "tool `{tool}` advertises the MCP Apps resource `{uri}`, which {complaint}."
            );
        }
    }

    /// The UI-bound tools whose `resourceUri` a host will not be able to fetch,
    /// each with what is wrong with it. Split out of
    /// [`Self::validate_ui_resources`] so the classification is testable without
    /// capturing log output.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    fn ui_resource_problems(&self) -> Vec<(String, Uri, &'static str)> {
        self.options
            .tools
            .as_ref()
            .values()
            .filter_map(|tool| {
                let uri = tool.ui()?.resource_uri?;
                let complaint = if !crate::types::apps::is_ui_uri(&uri) {
                    "does not use the reserved `ui://` scheme, which is what marks a \
                     resource as an MCP App. A host will not render this binding even \
                     when the resource itself is served. (The `#[tool]` macro refuses \
                     this at compile time; `Tool::with_ui` cannot.)"
                } else if uri.contains('{') {
                    "carries a template segment, and a host fetches the URI verbatim \
                     rather than substituting the tool's arguments into it. Name a \
                     concrete resource: the document is the static half of an MCP App \
                     and the data belongs in the tool's result"
                } else if !self.options.serves_ui_resource(&uri) {
                    "is not served by anything here, so the host's `resources/read` \
                     will fail and the tool will render without a UI. Register it with \
                     App::add_ui_resource or App::map_ui_resource"
                } else {
                    return None;
                };
                Some((tool.name.clone(), uri, complaint))
            })
            .collect()
    }

    /// Registers a tool named `name` that `tools/call` runs `handler` for, and returns the
    /// [`Tool`] for further configuration.
    ///
    /// The tool is listed by `tools/list` and the server declares the tools capability. A second
    /// tool with a name already registered is ignored: the first one and its handler stay, and
    /// that is the [`Tool`] returned.
    ///
    /// # Argument names
    ///
    /// A call's `arguments` are read **by name**. Rust does not keep a
    /// closure's parameter names, so a tool registered this way publishes and
    /// reads the positional `arg0`, `arg1`, ... names. To give them the names
    /// you wrote, use [`Tool::with_arg_names`], the [`crate::map_tool`] macro,
    /// or the `#[tool]` attribute -- each declares the names and renames the
    /// published schema together, so the two cannot disagree.
    ///
    /// Overriding the schema with [`Tool::with_input_schema`] does *not* by
    /// itself change what the handler reads; a tool left in that state fails
    /// [`App::run`] at startup rather than on a peer's first call.
    ///
    /// # Synchronous handlers
    ///
    /// The handler may return its value directly instead of a future. Which
    /// shape it is is read off the signature, so both forms register the same
    /// way and need no separate method. A synchronous handler runs on the
    /// runtime thread that dispatched the call: keep it to computation and
    /// lookups, and leave blocking I/O to an asynchronous handler. See
    /// [`ToolHandler`] and [`crate::marker::Immediate`].
    ///
    /// A synchronous handler that really does block -- file I/O, a synchronous
    /// driver, a long computation -- goes through [`blocking`](crate::blocking)
    /// (or `#[tool(blocking)]`), which runs it on Tokio's blocking pool
    /// instead:
    ///
    /// ```no_run
    /// # use neva::{App, blocking};
    /// # let mut app = App::new();
    /// app.map_tool("read_file", blocking(|path: String| {
    ///     std::fs::read_to_string(path).unwrap_or_default()
    /// }))
    /// .with_arg_names(["path"]);
    /// ```
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// app.map_tool("hello", |name: String| async move {
    ///     format!("Hello, {name}")
    /// })
    /// .with_arg_names(["name"]);
    ///
    /// // The same tool, synchronously.
    /// app.map_tool("hello_sync", |name: String| format!("Hello, {name}"))
    ///     .with_arg_names(["name"]);
    ///
    /// # app.run().await;
    /// # }
    /// ```
    pub fn map_tool<F, R, Args, M>(&mut self, name: impl Into<String>, handler: F) -> &mut Tool
    where
        F: ToolHandler<Args, M, Output = R>,
        R: Into<CallToolResponse> + Send + 'static,
        Args: FromHandlerArgs<CallToolRequestParams> + Send + Sync + 'static,
        M: 'static,
    {
        self.options.add_tool(Tool::new(name, handler))
    }

    /// Adds a resource with a fixed `uri` to the list `resources/list` answers with, and returns
    /// it for further configuration.
    ///
    /// The server declares the resources capability. Reading the resource is up to a template
    /// registered with [`map_resource`](Self::map_resource) that matches `uri`; a resource added
    /// twice under one `uri` keeps the first.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let mut app = App::new();
    ///
    /// app.add_resource("res://readme", "readme");
    ///
    /// app.map_resource("res://{name}", "read_resource", |name: String| async move {
    ///     (format!("res://{name}"), format!("Resource: {name} content"))
    /// });
    /// ```
    pub fn add_resource<U: Into<Uri>, S: Into<String>>(
        &mut self,
        uri: U,
        name: S,
    ) -> &mut Resource {
        let resource = Resource::new(uri, name);
        self.options.add_resource(resource)
    }

    /// Adds a `ui://` MCP Apps resource serving `html`, returning it for further
    /// configuration.
    ///
    /// This is the whole server side of an MCP App's presentation half: the HTML
    /// answers `resources/read` on `uri` as
    /// [`APP_MIME_TYPE`](crate::types::APP_MIME_TYPE), a tool points at it with
    /// [`Tool::with_ui`], and the host does the rest. Whether it also appears in
    /// `resources/list` is
    /// [`AppsExtension::with_listed_resources`](crate::app::extension::AppsExtension::with_listed_resources);
    /// off by default.
    ///
    /// The returned `&mut` stays live for the rest of the builder chain -- the
    /// resource is materialized when the server starts, not when this returns.
    ///
    /// # Authorization
    ///
    /// Unrestricted unless you say otherwise: on an OAuth-protected server
    /// anyone who can reach the resource can read it. That is usually right --
    /// the document is a template a host is expected to prefetch and review at
    /// connection time, while the data it displays comes from a tool, which
    /// carries its own `Tool::with_roles`.
    /// When the markup itself is sensitive, restrict it on the returned
    /// resource with `with_roles` and `with_permissions`, exactly as on a
    /// resource template.
    ///
    /// # Examples
    /// ```no_run
    /// use neva::{App, types::UiCsp};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new().with_options(|opt| opt.with_apps());
    ///
    /// app.add_ui_resource("ui://weather/dashboard", "dashboard", "<!doctype html>...")
    ///     .with_title("Weather dashboard")
    ///     .with_csp(UiCsp::new().with_connect_domains(["https://api.openweathermap.org"]));
    ///
    /// app.map_tool("get_weather", |city: String| async move { format!("Sunny in {city}") })
    ///     .with_arg_names(["city"])
    ///     .with_ui("ui://weather/dashboard");
    ///
    /// # app.run().await;
    /// # }
    /// ```
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    pub fn add_ui_resource<U, S, H>(
        &mut self,
        uri: U,
        name: S,
        html: H,
    ) -> &mut extension::UiResource
    where
        U: Into<Uri>,
        S: Into<String>,
        H: Into<String>,
    {
        let resource = extension::UiResource::new(uri, name, html);
        self.options.add_ui_resource(resource)
    }

    /// Registers a resource template: `resources/read` for a URI that matches `uri` runs `handler`
    /// with the template's variables.
    ///
    /// The template is listed by `resources/templates/list` and returned for further
    /// configuration, and the server declares the resources capability. A read that no template
    /// matches is answered with a resource-not-found error naming the URI.
    ///
    /// The handler may be asynchronous or synchronous, exactly as for
    /// [`Self::map_tool`]; see [`ReadResourceHandler`].
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// app.map_resource("res://{name}", "read_resource", |name: String| async move {
    ///     (format!("res://{name}"), format!("Resource: {name} content"))
    /// });
    ///
    /// // The same resource, synchronously.
    /// app.map_resource("txt://{name}", "read_text", |name: String| {
    ///     (format!("txt://{name}"), format!("Resource: {name} content"))
    /// });
    ///
    /// # app.run().await;
    /// # }
    /// ```
    pub fn map_resource<F, R, Args, M>(
        &mut self,
        uri: impl Into<Uri>,
        name: impl Into<String>,
        handler: F,
    ) -> &mut ResourceTemplate
    where
        F: ReadResourceHandler<Args, M, Output = R>,
        R: TryInto<ReadResourceResult> + Send + 'static,
        R::Error: Into<Error>,
        Args: TryFrom<ReadResourceRequestParams, Error = Error> + Send + Sync + 'static,
        M: 'static,
    {
        let handler = ResourceFunc::new(handler);
        let template = ResourceTemplate::new(uri, name);

        self.options.add_resource_template(template, handler)
    }

    /// Maps a `ui://` MCP Apps resource to a function that generates its HTML.
    ///
    /// The templated counterpart of [`Self::add_ui_resource`], for HTML that is
    /// computed rather than fixed. Defaults the template's MIME type to
    /// [`APP_MIME_TYPE`](crate::types::APP_MIME_TYPE); the handler still owns
    /// what it returns, so set the content item's own MIME type and `_meta.ui`
    /// on the [`TextResourceContents`](crate::types::TextResourceContents) it
    /// hands back.
    ///
    /// Unlike [`Self::add_ui_resource`], this registers a genuine template, so
    /// it appears in `resources/templates/list`.
    ///
    /// # Examples
    /// ```no_run
    /// use neva::{App, types::{APP_MIME_TYPE, TextResourceContents}};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new().with_options(|opt| opt.with_apps());
    ///
    /// app.map_ui_resource("ui://report/{id}", "report", |id: String| async move {
    ///     TextResourceContents::new(
    ///         format!("ui://report/{id}"),
    ///         format!("<!doctype html><title>Report {id}</title>"),
    ///     )
    ///     .with_mime(APP_MIME_TYPE)
    /// });
    ///
    /// # app.run().await;
    /// # }
    /// ```
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    pub fn map_ui_resource<F, R, Args, M>(
        &mut self,
        uri: impl Into<Uri>,
        name: impl Into<String>,
        handler: F,
    ) -> &mut ResourceTemplate
    where
        F: ReadResourceHandler<Args, M, Output = R>,
        R: TryInto<ReadResourceResult> + Send + 'static,
        R::Error: Into<Error>,
        Args: TryFrom<ReadResourceRequestParams, Error = Error> + Send + Sync + 'static,
        M: 'static,
    {
        let template = self.map_resource(uri, name, handler);
        template.with_mime(crate::types::APP_MIME_TYPE);
        template
    }

    /// Registers a prompt named `name` that `prompts/get` runs `handler` for, and returns the
    /// [`Prompt`] for further configuration.
    ///
    /// The prompt is listed by `prompts/list` and the server declares the prompts capability. A
    /// second prompt with a name already registered is ignored: the first one and its handler
    /// stay, and that is the [`Prompt`] returned.
    ///
    /// # Argument names
    ///
    /// A request's `arguments` are read **by name**, and Rust does not keep a
    /// closure's parameter names -- a prompt registered this way publishes and
    /// reads the positional `arg0`, `arg1`, ... names until
    /// [`Prompt::with_args`] gives them yours. [`crate::map_prompt`] and the
    /// `#[prompt]` attribute do that for you.
    ///
    /// The handler may be asynchronous or synchronous, exactly as for
    /// [`Self::map_tool`]; see [`PromptHandler`].
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, types::Role};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// app.map_prompt("analyze-code", |lang: String| async move {
    ///     (format!("Language: {lang}"), Role::User)
    /// })
    /// .with_args(["lang"]);
    ///
    /// # app.run().await;
    /// # }
    /// ```
    pub fn map_prompt<F, R, Args, M>(&mut self, name: impl Into<String>, handler: F) -> &mut Prompt
    where
        F: PromptHandler<Args, M, Output = R>,
        R: TryInto<GetPromptResult> + Send + 'static,
        R::Error: Into<Error>,
        Args: FromHandlerArgs<GetPromptRequestParams> + Send + Sync + 'static,
        M: 'static,
    {
        self.options.add_prompt(Prompt::new(name, handler))
    }

    /// Registers the handler that answers `resources/list`.
    ///
    /// It replaces the built-in one, which lists the resources added with
    /// [`add_resource`](Self::add_resource) ten to a page; those are then no longer listed unless
    /// the handler returns them. The handler may return anything that converts into a
    /// [`ListResourcesResult`], such as an array or a `Vec` of [`Resource`].
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, types::{Resource, ListResourcesRequestParams}};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// app.map_resources(|_params: ListResourcesRequestParams| async move {
    ///     [
    ///         Resource::new("res://res1", "res1"),
    ///         Resource::new("res://res2", "res2")
    ///     ]
    /// });
    ///
    /// // A fixed catalogue has nothing to await:
    /// app.map_resources(|_params: ListResourcesRequestParams| {
    ///     [Resource::new("res://res1", "res1")]
    /// });
    ///
    /// # app.run().await;
    /// # }
    /// ```
    pub fn map_resources<F, Args, R, M>(&mut self, handler: F) -> &mut Self
    where
        F: ListResourcesHandler<Args, M, Output = R> + Clone + Send + Sync + 'static,
        Args: FromHandlerParams + Send + Sync + 'static,
        R: Into<ListResourcesResult>,
        M: 'static,
    {
        let handler = move |params, args| {
            let handler = handler.clone();
            async move { handler.call(params, args).await.into() }
        };
        self.map_handler(crate::types::resource::commands::LIST, handler);
        self
    }

    /// Registers the handler that answers `completion/complete`.
    ///
    /// Without one, every completion request is answered with an empty list. The handler may
    /// return anything that converts into a [`CompleteResult`], such as an array or a `Vec` of
    /// strings.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, types::{CompleteRequestParams, CompleteResult}};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// app.map_completion(|_params: CompleteRequestParams| async move {
    ///     ["Item 1", "Item 2", "Item 3"]
    /// });
    ///
    /// // A fixed list has nothing to await:
    /// app.map_completion(|_params: CompleteRequestParams| ["Item 1", "Item 2"]);
    ///
    /// # app.run().await;
    /// # }
    /// ```
    pub fn map_completion<F, Args, R, M>(&mut self, handler: F) -> &mut Self
    where
        F: CompletionHandler<Args, M, Output = R> + Clone + Send + Sync + 'static,
        Args: FromHandlerParams + Send + Sync + 'static,
        R: Into<CompleteResult>,
        M: 'static,
    {
        let handler = move |params, args| {
            let handler = handler.clone();
            async move { handler.call(params, args).await.into() }
        };
        self.map_handler(crate::types::completion::commands::COMPLETE, handler);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::App;
    use crate::types::{MessageBatch, MessageEnvelope};

    #[test]
    fn it_enables_greeting_with_with_greeting() {
        let app = App::new().with_greeting();
        assert!(app.greeting);
    }

    /// <https://github.com/RomanEmreis/neva/issues/179>: a client that closes
    /// the server's input still reads its output, so a request read before
    /// the input closed is answered, and only then does `run` return.
    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn a_request_read_before_the_input_closed_is_answered() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::time::{Duration, timeout};

        let (server_end, client_end) = tokio::io::duplex(64 * 1024);
        let mut app = App::new()
            .without_greeting()
            .with_options(|opt| opt.with_in_memory(server_end));
        app.map_tool("slow", || async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "done"
        });
        let server = tokio::spawn(app.run());

        #[cfg_attr(feature = "legacy-spec", allow(unused_mut))]
        let mut call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "slow", "arguments": {} }
        });
        #[cfg(not(feature = "legacy-spec"))]
        {
            call["params"]["_meta"] = serde_json::json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        }
        let (output, mut input) = tokio::io::split(client_end);
        input
            .write_all(format!("{call}\n").as_bytes())
            .await
            .expect("write the call");
        // Closes the server's input; its output stays open.
        input.shutdown().await.expect("close the server's input");

        let answer = timeout(Duration::from_secs(5), async {
            let mut lines = BufReader::new(output).lines();
            while let Some(line) = lines.next_line().await.expect("read the output") {
                let msg: serde_json::Value = serde_json::from_str(&line).expect("a JSON line");
                if msg.get("id").is_some() {
                    return Some(msg);
                }
            }
            None
        })
        .await
        .expect("the answer must arrive within 5s")
        .expect("the server's output ended without the answer");
        assert_eq!(answer["id"], 1, "{answer}");
        assert_eq!(answer["result"]["content"][0]["text"], "done", "{answer}");

        timeout(Duration::from_secs(5), server)
            .await
            .expect("`run` must return once its input closed")
            .expect("the server task panicked");
    }

    /// <https://github.com/RomanEmreis/neva/issues/178>: a server its
    /// transport stopped, not a signal or a `ShutdownHandle`, leaves no task
    /// behind, its signal watcher included -- whether its input closed or a
    /// read failed.
    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn a_server_its_transport_stopped_leaves_no_task_behind() {
        use tokio::io::AsyncWriteExt;
        use tokio::time::{Duration, Instant, sleep, timeout};

        let metrics = tokio::runtime::Handle::current().metrics();
        let before = metrics.num_alive_tasks();

        // Nothing, then the input closes; a line that is not UTF-8, so the
        // read fails.
        for input in [&b""[..], b"\xff\n"] {
            let (server_end, mut client_end) = tokio::io::duplex(64 * 1024);
            client_end.write_all(input).await.expect("write");
            drop(client_end);
            let app = App::new()
                .without_greeting()
                .with_options(|opt| opt.with_in_memory(server_end));
            timeout(Duration::from_secs(5), app.run())
                .await
                .expect("`run` must return once its transport ended");
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        while metrics.num_alive_tasks() > before && Instant::now() < deadline {
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            metrics.num_alive_tasks(),
            before,
            "a task outlived its server"
        );
    }

    /// The property names of a registered tool's `inputSchema`, sorted.
    fn schema_props(app: &App, tool: &str) -> Vec<String> {
        let tool = app.options.tools.as_ref().get(tool).expect("tool");
        #[cfg(feature = "legacy-spec")]
        let props = tool.input_schema.properties.as_ref().unwrap();
        #[cfg(not(feature = "legacy-spec"))]
        let props = tool.input_schema.as_value()["properties"]
            .as_object()
            .unwrap();

        let mut names = props.keys().cloned().collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn map_tool_macro_keeps_the_closures_parameter_names() {
        let mut app = App::new();
        crate::map_tool!(app, "greet", |name: String, age: i32| async move {
            format!("{name} is {age}")
        });

        assert_eq!(schema_props(&app, "greet"), ["age", "name"]);

        let names = &app.options.tools.as_ref().get("greet").unwrap().arg_names;
        assert!(names.is_declared());
        assert_eq!(names.get(0), "name");
        assert_eq!(names.get(1), "age");
    }

    #[test]
    fn map_tool_macro_accepts_a_sync_closure() {
        let mut app = App::new();
        crate::map_tool!(app, "greet", |name: String, age: i32| format!(
            "{name} is {age}"
        ));

        // The macro needs no rule of its own for the synchronous shape: it
        // passes the closure through as written and trait selection settles
        // which `ToolHandler` impl applies.
        assert_eq!(schema_props(&app, "greet"), ["age", "name"]);

        let names = &app.options.tools.as_ref().get("greet").unwrap().arg_names;
        assert!(names.is_declared());
        assert_eq!(names.get(0), "name");
        assert_eq!(names.get(1), "age");
    }

    #[tokio::test]
    async fn map_tool_accepts_a_sync_handler() {
        let mut app = App::new();
        app.map_tool("greet", |name: String| format!("Hello, {name}"))
            .with_arg_names(["name"]);

        let tool = app.options.tools.as_ref().get("greet").unwrap().clone();
        let resp = tool
            .call(crate::types::CallToolRequestParams::new("greet").with_args([("name", "John")]))
            .await
            .unwrap();

        assert!(
            serde_json::to_string(&resp)
                .unwrap()
                .contains("Hello, John")
        );
    }

    #[test]
    fn map_tool_macro_skips_metadata_parameters() {
        use crate::types::{Meta, ProgressToken};

        let mut app = App::new();
        crate::map_tool!(
            app,
            "greet",
            |token: Meta<ProgressToken>, name: String| async move {
                let _ = token;
                name
            }
        );

        // `token` is served from `_meta`: it is neither published nor named,
        // so `name` is still the first argument slot.
        assert_eq!(schema_props(&app, "greet"), ["name"]);
        assert_eq!(
            app.options
                .tools
                .as_ref()
                .get("greet")
                .unwrap()
                .arg_names
                .get(0),
            "name"
        );
    }

    #[test]
    fn map_tool_macro_names_an_optional_argument() {
        let mut app = App::new();
        crate::map_tool!(app, "greet", |name: String, age: Option<i32>| async move {
            format!("{name} {age:?}")
        });

        // An `Option<T>` parameter is an argument: it is named, published and
        // occupies a slot -- it just need not be supplied.
        assert_eq!(schema_props(&app, "greet"), ["age", "name"]);

        let names = &app.options.tools.as_ref().get("greet").unwrap().arg_names;
        assert_eq!(names.arity(), 2);
        assert_eq!(names.get(1), "age");
    }

    #[tokio::test]
    async fn map_prompt_macro_keeps_names_and_optionality() {
        use crate::types::Role;

        let mut app = App::new();
        crate::map_prompt!(
            app,
            "analyze",
            |ctx: crate::Context, lang: String, tone: Option<String>| async move {
                let _ = ctx;
                (format!("{lang} {tone:?}"), Role::User)
            }
        );

        let prompt = app.options.prompts.as_ref().get("analyze").expect("prompt");
        let args = prompt.args.as_ref().unwrap();

        // `ctx` is served from the request, so it is neither published nor
        // named; `tone` is published as an argument peers may leave out.
        assert_eq!(args.len(), 2);
        assert_eq!(args[0].name, "lang");
        assert_eq!(args[0].required, Some(true));
        assert_eq!(args[1].name, "tone");
        assert_eq!(args[1].required, Some(false));
        assert_eq!(prompt.arg_names.get(0), "lang");
        assert_eq!(prompt.arg_names.get(1), "tone");
    }

    #[tokio::test]
    async fn map_prompt_macro_accepts_a_sync_closure() {
        use crate::types::{GetPromptRequestParams, Role};
        use std::collections::HashMap;

        let mut app = App::new();
        crate::map_prompt!(app, "analyze", |lang: String| (
            format!("Analyze {lang}"),
            Role::User
        ));

        let prompt = app.options.prompts.as_ref().get("analyze").expect("prompt");
        let args = prompt.args.as_ref().unwrap();
        assert_eq!(args.len(), 1);
        assert_eq!(args[0].name, "lang");

        let result = prompt
            .call(GetPromptRequestParams {
                name: "analyze".into(),
                args: Some(HashMap::from([(
                    "lang".to_owned(),
                    serde_json::json!("rust"),
                )])),
                meta: None,
            })
            .await
            .unwrap();

        let msg = result.messages.first().unwrap();
        assert_eq!(msg.role, Role::User);
        assert!(serde_json::to_string(msg).unwrap().contains("Analyze rust"));
    }

    #[tokio::test]
    async fn map_resource_accepts_a_sync_handler() {
        use crate::types::{ReadResourceRequestParams, ResourceContents, Uri};

        let mut app = App::new();
        app.map_resource("res://{name}", "read", |name: String| {
            ResourceContents::new(format!("res://{name}"))
                .with_mime("text/plain")
                .with_text(name)
        });

        let uri: Uri = "res://report".into();
        let (handler, args) = app.options.read_resource(&uri).expect("route");
        let result = handler
            .call(
                ReadResourceRequestParams {
                    uri,
                    meta: None,
                    args: None,
                }
                .with_args(args)
                .into(),
            )
            .await
            .unwrap();

        assert_eq!(result.contents.len(), 1);
        assert!(
            serde_json::to_string(&result)
                .unwrap()
                .contains("res://report")
        );
    }

    #[test]
    fn map_handler_accepts_a_sync_handler() {
        let mut app = App::new();

        // Both shapes register through the same method; that this compiles is
        // the assertion -- the marker is inferred from each signature.
        app.map_handler("ping", || "pong");
        app.map_handler("ping_later", || async { "pong" });

        assert!(app.handlers.contains_key("ping"));
        assert!(app.handlers.contains_key("ping_later"));
    }

    #[test]
    fn blocking_wraps_a_handler_for_every_primitive() {
        use crate::blocking;
        use crate::types::{
            CompleteRequestParams, ListResourcesRequestParams, Resource, ResourceContents, Role,
        };

        let mut app = App::new();

        // One adapter, every registration point.
        app.map_tool("sum", blocking(|a: i32, b: i32| a + b));
        app.map_prompt(
            "analyze",
            blocking(|lang: String| (format!("Analyze {lang}"), Role::User)),
        );
        app.map_resource(
            "res://{name}",
            "read",
            blocking(|name: String| ResourceContents::new(format!("res://{name}"))),
        );
        app.map_handler("ping", blocking(|| "pong"));
        app.map_resources(blocking(|_params: ListResourcesRequestParams| {
            [Resource::new("res://one", "one")]
        }));
        app.map_completion(blocking(|params: CompleteRequestParams| [params.arg.value]));

        assert!(app.options.tools.as_ref().get("sum").is_some());
        assert!(app.options.prompts.as_ref().get("analyze").is_some());
        assert!(app.handlers.contains_key("ping"));
        assert!(
            app.handlers
                .contains_key(crate::types::resource::commands::LIST)
        );
        assert!(
            app.handlers
                .contains_key(crate::types::completion::commands::COMPLETE)
        );
    }

    #[test]
    fn map_resources_and_map_completion_accept_sync_handlers() {
        use crate::types::{CompleteRequestParams, ListResourcesRequestParams, Resource};

        let mut app = App::new();

        // Both shapes register through the same method; that this compiles is
        // the assertion -- the marker is inferred from each signature.
        app.map_resources(|_params: ListResourcesRequestParams| {
            [Resource::new("res://one", "one")]
        });
        app.map_completion(|params: CompleteRequestParams| [params.arg.value]);

        assert!(
            app.handlers
                .contains_key(crate::types::resource::commands::LIST)
        );
        assert!(
            app.handlers
                .contains_key(crate::types::completion::commands::COMPLETE)
        );
    }

    #[test]
    fn a_bare_closure_publishes_the_names_it_reads() {
        let mut app = App::new();
        app.map_tool("greet", |name: String, age: i32| async move {
            format!("{name} is {age}")
        });

        let tool = app.options.tools.as_ref().get("greet").unwrap();

        assert!(!tool.arg_names.is_declared());
        assert_eq!(tool.arg_names.arity(), 2);
        assert_eq!(schema_props(&app, "greet"), ["arg0", "arg1"]);
    }

    /// A hand-written schema with a single required `name` string property,
    /// spelled for whichever schema model the build uses.
    fn name_schema() -> crate::types::ToolInputSchema {
        const JSON: &str = r#"{"type":"object","properties":{"name":{"type":"string"}}}"#;
        #[cfg(feature = "legacy-spec")]
        {
            crate::types::tool::ToolSchema::from_json_str(JSON)
        }
        #[cfg(not(feature = "legacy-spec"))]
        {
            crate::types::schema_2020::InputSchema::from_json_str(JSON).unwrap_or_default()
        }
    }

    #[test]
    #[should_panic(expected = "publishes an inputSchema without the argument `arg0`")]
    fn startup_rejects_a_schema_the_handler_cannot_read() {
        let mut app = App::new();
        app.map_tool("greet", |name: String| async move { name })
            .with_input_schema(|_| name_schema());

        app.validate_arg_names();
    }

    #[test]
    #[should_panic(expected = "declares 1 argument name(s) but its handler takes 2")]
    fn startup_rejects_a_miscounted_declaration() {
        let mut app = App::new();
        app.map_tool("greet", |name: String, age: i32| async move {
            format!("{name} is {age}")
        })
        .with_arg_names(["name"]);

        app.validate_arg_names();
    }

    /// Zero is a count like any other: a name handed to a handler that reads
    /// none is the same miscount as too few names for one that reads several.
    #[test]
    #[should_panic(expected = "declares 1 argument name(s) but its handler takes 0")]
    fn startup_rejects_a_declaration_on_a_zero_arity_handler() {
        let mut app = App::new();
        app.map_tool("ping", || async { "pong" })
            .with_arg_names(["value"]);

        app.validate_arg_names();
    }

    /// The counterpart: naming nothing for a handler that reads nothing is a
    /// declaration that agrees with its handler, and is left alone.
    #[test]
    fn startup_accepts_an_empty_declaration_on_a_zero_arity_handler() {
        let mut app = App::new();
        app.map_tool("ping", || async { "pong" })
            .with_arg_names(Vec::<String>::new());

        app.validate_arg_names();
    }

    #[test]
    #[should_panic(expected = "declares the argument `q` but publishes an inputSchema without it")]
    fn startup_rejects_names_the_schema_does_not_offer() {
        let mut app = App::new();
        app.map_tool("search", |q: String| async move { q })
            .with_input_schema(|_| {
                const JSON: &str = r#"{"type":"object","properties":{"query":{"type":"string"}}}"#;
                #[cfg(feature = "legacy-spec")]
                {
                    crate::types::tool::ToolSchema::from_json_str(JSON)
                }
                #[cfg(not(feature = "legacy-spec"))]
                {
                    crate::types::schema_2020::InputSchema::from_json_str(JSON).unwrap_or_default()
                }
            })
            .with_arg_names(["q"]);

        app.validate_arg_names();
    }

    /// A schema may name an argument by pattern rather than list it, and the
    /// top-level map is then not the whole story either.
    #[test]
    #[cfg(not(feature = "legacy-spec"))]
    fn startup_accepts_a_schema_with_pattern_properties() {
        let mut app = App::new();
        app.map_tool("search", |q: String, page: i32| async move {
            format!("{q}{page}")
        })
        .with_input_schema(|_| {
            crate::types::schema_2020::InputSchema::from_json_str(
                r#"{
                    "type": "object",
                    "properties": { "page": { "type": "number" } },
                    "patternProperties": { "^q$": { "type": "string" } },
                    "required": ["page", "q"]
                }"#,
            )
            .unwrap_or_default()
        })
        .with_arg_names(["q", "page"]);

        app.validate_arg_names();
    }

    /// Permitting further names is not the same as naming one. A schema left
    /// open by `additionalProperties` still tells no peer to send `q`, so the
    /// tool is as uncallable as with a closed schema and is still reported.
    #[test]
    #[should_panic(expected = "declares the argument `q` but publishes an inputSchema without it")]
    #[cfg(not(feature = "legacy-spec"))]
    fn startup_checks_a_schema_left_open_to_further_properties() {
        let mut app = App::new();
        app.map_tool("search", |q: String| async move { q })
            .with_input_schema(|_| {
                crate::types::schema_2020::InputSchema::from_json_str(
                    r#"{"type":"object","properties":{},"additionalProperties":{"type":"string"}}"#,
                )
                .unwrap_or_default()
            })
            .with_arg_names(["q"]);

        app.validate_arg_names();
    }

    /// `propertyNames` constrains what names may appear; it declares none. It
    /// is no reason to stop checking, least of all next to an
    /// `additionalProperties: false` that closes the schema outright.
    #[test]
    #[should_panic(expected = "declares the argument `q` but publishes an inputSchema without it")]
    #[cfg(not(feature = "legacy-spec"))]
    fn startup_checks_a_schema_constraining_property_names() {
        let mut app = App::new();
        app.map_tool("search", |q: String| async move { q })
            .with_input_schema(|_| {
                crate::types::schema_2020::InputSchema::from_json_str(
                    r#"{
                        "type": "object",
                        "properties": { "query": { "type": "string" } },
                        "propertyNames": { "pattern": "^[a-z]+$" },
                        "additionalProperties": false
                    }"#,
                )
                .unwrap_or_default()
            })
            .with_arg_names(["q"]);

        app.validate_arg_names();
    }

    /// `not` composes the other way round: it says what an instance must fail.
    /// A name under it is one no peer may send, so it cannot be the one that
    /// makes the top-level map incomplete, and the check still applies.
    #[test]
    #[should_panic(expected = "declares the argument `q` but publishes an inputSchema without it")]
    #[cfg(not(feature = "legacy-spec"))]
    fn startup_checks_a_schema_whose_only_composition_is_not() {
        let mut app = App::new();
        app.map_tool("search", |q: String| async move { q })
            .with_input_schema(|_| {
                crate::types::schema_2020::InputSchema::from_json_str(
                    r#"{
                        "type": "object",
                        "properties": { "query": { "type": "string" } },
                        "not": { "required": ["forbidden"] },
                        "additionalProperties": false
                    }"#,
                )
                .unwrap_or_default()
            })
            .with_arg_names(["q"]);

        app.validate_arg_names();
    }

    /// `additionalProperties: false` closes the schema; the map is exhaustive
    /// and the check applies as plainly as it does without the keyword.
    #[test]
    #[should_panic(expected = "declares the argument `q` but publishes an inputSchema without it")]
    #[cfg(not(feature = "legacy-spec"))]
    fn startup_still_checks_a_closed_schema() {
        let mut app = App::new();
        app.map_tool("search", |q: String| async move { q })
            .with_input_schema(|_| {
                crate::types::schema_2020::InputSchema::from_json_str(
                    r#"{"type":"object","properties":{"query":{"type":"string"}},"additionalProperties":false}"#,
                )
                .unwrap_or_default()
            })
            .with_arg_names(["q"]);

        app.validate_arg_names();
    }

    /// A schema that describes its arguments through `$ref` or a composition
    /// keyword has no top-level `properties` to check against, and is left
    /// alone rather than failed on a guess.
    #[test]
    fn startup_accepts_a_schema_without_top_level_properties() {
        let mut app = App::new();
        app.map_tool("search", |q: String| async move { q })
            .with_input_schema(|_| {
                const JSON: &str = r##"{"$ref": "#/$defs/Args"}"##;
                #[cfg(feature = "legacy-spec")]
                {
                    crate::types::tool::ToolSchema::from_json_str(JSON)
                }
                #[cfg(not(feature = "legacy-spec"))]
                {
                    crate::types::schema_2020::InputSchema::from_json_str(JSON).unwrap_or_default()
                }
            })
            .with_arg_names(["q"]);

        app.validate_arg_names();
    }

    /// A schema may describe some arguments in its top-level `properties` and
    /// the rest through composition. The map alone is then not the whole
    /// story, and reading it as if it were would fail a well-formed tool.
    #[test]
    #[cfg(not(feature = "legacy-spec"))]
    fn startup_accepts_a_schema_with_composed_properties() {
        let mut app = App::new();
        app.map_tool("search", |q: String, page: i32| async move {
            format!("{q}{page}")
        })
        .with_input_schema(|_| {
            crate::types::schema_2020::InputSchema::from_json_str(
                r#"{
                    "type": "object",
                    "properties": { "q": { "type": "string" } },
                    "allOf": [
                        { "properties": { "page": { "type": "number" } } }
                    ]
                }"#,
            )
            .unwrap_or_default()
        })
        .with_arg_names(["q", "page"]);

        app.validate_arg_names();
    }

    #[test]
    #[should_panic(expected = "prompt `analyze` publishes 1 argument(s) but its handler takes 2")]
    fn startup_rejects_a_prompt_that_publishes_too_few_args() {
        use crate::types::Role;

        let mut app = App::new();
        app.map_prompt("analyze", |topic: String, tone: String| async move {
            (format!("{topic}{tone}"), Role::User)
        })
        .with_args(["topic"]);

        app.validate_arg_names();
    }

    #[test]
    #[should_panic(expected = "prompt `analyze` publishes the argument `topic` twice")]
    fn startup_rejects_a_prompt_with_duplicate_arg_names() {
        use crate::types::Role;

        let mut app = App::new();
        app.map_prompt("analyze", |topic: String, tone: String| async move {
            (format!("{topic}{tone}"), Role::User)
        })
        .with_args(["topic", "topic"]);

        app.validate_arg_names();
    }

    #[test]
    #[should_panic(expected = "tool `greet` declares the argument name `name` twice")]
    fn startup_rejects_a_tool_with_duplicate_arg_names() {
        let mut app = App::new();
        app.map_tool("greet", |first: String, last: String| async move {
            format!("{first}{last}")
        })
        .with_arg_names(["name", "name"]);

        app.validate_arg_names();
    }

    #[test]
    fn startup_accepts_a_prompt_that_publishes_every_arg() {
        use crate::types::Role;

        let mut app = App::new();
        app.map_prompt("analyze", |topic: String, tone: String| async move {
            (format!("{topic}{tone}"), Role::User)
        })
        .with_args(["topic", "tone"]);

        let prompt = app.options.prompts.as_ref().get("analyze").unwrap();
        assert_eq!(prompt.arg_names.arity(), 2);
        assert_eq!(prompt.arg_names.get(1), "tone");

        app.validate_arg_names();
    }

    #[test]
    fn startup_accepts_a_declared_tool() {
        let mut app = App::new();
        app.map_tool("greet", |name: String| async move { name })
            .with_input_schema(|_| name_schema())
            .with_arg_names(["name"]);

        app.validate_arg_names();
    }

    #[cfg(not(feature = "legacy-spec"))]
    #[test]
    fn with_max_state_bytes_sets_the_option() {
        let app = App::new().with_max_state_bytes(4096);
        assert_eq!(app.options.max_state_bytes(), 4096);
    }

    #[cfg(not(feature = "legacy-spec"))]
    #[test]
    fn registers_discover_not_initialize() {
        let app = App::new();
        assert!(app.handlers.contains_key(crate::commands::DISCOVER));
        assert!(!app.handlers.contains_key(crate::commands::INIT));
    }

    #[cfg(feature = "legacy-spec")]
    #[test]
    fn default_registers_initialize() {
        let app = App::new();
        assert!(app.handlers.contains_key(crate::commands::INIT));
    }

    #[test]
    fn it_disables_greeting_with_without_greeting() {
        let app = App::new().without_greeting();
        assert!(!app.greeting);
    }

    #[test]
    fn batch_filtering_notifications_yield_no_response_slots() {
        use crate::types::notification::Notification;

        // Build a notification-only batch
        let batch = MessageBatch::new(vec![
            MessageEnvelope::Notification(Notification::new("notifications/foo", None)),
            MessageEnvelope::Notification(Notification::new("notifications/bar", None)),
        ])
        .expect("non-empty batch must be constructable");

        // Replicate the filter logic from execute_batch:
        // Request -> Some(response slot), Notification/Response -> None
        let response_slots: Vec<MessageEnvelope> = batch
            .into_iter()
            .filter_map(|envelope| match envelope {
                MessageEnvelope::Request(_) => Some(envelope),
                _ => None,
            })
            .collect();

        assert!(
            response_slots.is_empty(),
            "notification-only batch must produce zero response slots"
        );
    }

    #[test]
    fn batch_filtering_requests_yield_response_slots() {
        use crate::types::{Request, RequestId};

        // Build a request-only batch
        let req1 = Request::new(Some(RequestId::Number(1)), "tools/list", None::<()>);
        let req2 = Request::new(Some(RequestId::Number(2)), "ping", None::<()>);
        let batch = MessageBatch::new(vec![
            MessageEnvelope::Request(req1),
            MessageEnvelope::Request(req2),
        ])
        .expect("non-empty batch must be constructable");

        // Replicate the filter: only Request envelopes produce response slots
        let response_slots: Vec<MessageEnvelope> = batch
            .into_iter()
            .filter_map(|envelope| match envelope {
                MessageEnvelope::Request(_) => Some(envelope),
                _ => None,
            })
            .collect();

        assert_eq!(
            response_slots.len(),
            2,
            "two requests must produce two response slots"
        );
    }

    /// MCP Apps: the listing switch lives on the extension while the resources
    /// are added through `App`, so the two must not care which comes first.
    #[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
    mod apps {
        use super::*;
        use crate::app::extension::AppsExtension;

        async fn listed_uris(app: App) -> Vec<String> {
            let (resources, _) = app.options.into_runtime().list_resources_page(None, 10);
            resources.into_iter().map(|r| r.uri.to_string()).collect()
        }

        #[tokio::test]
        async fn the_extension_may_be_registered_before_the_resources() {
            let mut app = App::new().with_extension(AppsExtension::new().with_listed_resources());
            app.add_ui_resource("ui://clock/app.html", "clock", "<html>");

            assert_eq!(listed_uris(app).await, ["ui://clock/app.html"]);
        }

        #[tokio::test]
        async fn the_extension_may_be_registered_after_the_resources() {
            let mut app = App::new();
            app.add_ui_resource("ui://clock/app.html", "clock", "<html>");
            let app = app.with_extension(AppsExtension::new().with_listed_resources());

            assert_eq!(listed_uris(app).await, ["ui://clock/app.html"]);
        }

        #[tokio::test]
        async fn with_apps_takes_the_unlisted_default() {
            let mut app = App::new().with_options(|opt| opt.with_apps());
            app.add_ui_resource("ui://clock/app.html", "clock", "<html>");

            assert!(listed_uris(app).await.is_empty());
        }

        #[test]
        fn a_ui_bound_tool_carries_the_resource_uri_and_stays_model_visible() {
            let mut app = App::new();
            app.map_tool("get_time", || async { "12:00" })
                .with_ui("ui://clock/app.html");

            let tool = app.options.tools.as_ref().get("get_time").unwrap();

            assert_eq!(
                tool.ui().and_then(|ui| ui.resource_uri).as_deref(),
                Some("ui://clock/app.html")
            );
            assert!(
                tool.is_model_visible(),
                "an omitted visibility means both scopes"
            );
        }

        #[test]
        fn an_app_only_tool_is_still_registered_normally() {
            // Hiding it from the agent is the host's job, not ours: the tool is
            // in the registry like any other and `tools/list` will carry it.
            let mut app = App::new();
            app.map_tool("refresh", || async { "ok" })
                .with_ui("ui://clock/app.html")
                .with_visibility([crate::types::UiVisibility::App]);

            let tool = app.options.tools.as_ref().get("refresh").unwrap();

            assert!(!tool.is_model_visible());
            assert!(tool.is_app_visible());
        }

        #[test]
        fn a_templated_resource_uri_is_reported() {
            // A host passes `resourceUri` to `resources/read` verbatim. Route
            // matching resolves `{id}` against the template, so the read
            // *succeeds* -- and returns a report for the literal `{id}`. Nothing
            // downstream can notice, which is why this is caught at startup.
            let mut app = App::new();
            app.map_ui_resource("ui://report/{id}", "report", |id: String| async move {
                crate::types::TextResourceContents::new(format!("ui://report/{id}"), "<html>")
            });
            app.map_tool("show_report", |_id: String| async { "ok" })
                .with_ui("ui://report/{id}");

            let problems = app.ui_resource_problems();

            assert_eq!(problems.len(), 1);
            assert_eq!(problems[0].0, "show_report");
            assert!(
                problems[0].2.contains("template segment"),
                "{}",
                problems[0].2
            );
        }

        #[test]
        fn a_resource_uri_on_the_wrong_scheme_is_reported() {
            // The macro refuses this at compile time; the fluent builder cannot,
            // and the resource being served is not enough -- `ui://` is what
            // declares an MCP App, and a host renders nothing else.
            let mut app = App::new();
            app.map_resource("res://dashboard", "dashboard", || async {
                crate::types::TextResourceContents::new("res://dashboard", "<html>")
            });
            app.map_tool("show", || async { "ok" })
                .with_ui("res://dashboard");

            let problems = app.ui_resource_problems();

            assert_eq!(problems.len(), 1);
            assert!(
                problems[0].2.contains("reserved `ui://` scheme"),
                "{}",
                problems[0].2
            );
        }

        #[test]
        fn a_resource_uri_nothing_serves_is_reported() {
            let mut app = App::new();
            app.map_tool("get_time", || async { "12:00" })
                .with_ui("ui://clock/app.html");

            let problems = app.ui_resource_problems();

            assert_eq!(problems.len(), 1);
            assert!(problems[0].2.contains("not served"), "{}", problems[0].2);
        }

        #[test]
        fn a_concrete_uri_that_is_served_is_not_reported() {
            let mut app = App::new();
            app.add_ui_resource("ui://clock/app.html", "clock", "<html>");
            app.map_tool("get_time", || async { "12:00" })
                .with_ui("ui://clock/app.html");

            assert!(app.ui_resource_problems().is_empty());
        }

        #[test]
        fn a_tool_without_a_ui_is_never_reported() {
            let mut app = App::new();
            app.map_tool("plain", || async { "ok" });

            assert!(app.ui_resource_problems().is_empty());
        }

        #[tokio::test]
        async fn map_ui_resource_defaults_the_template_mime_type() {
            let mut app = App::new();
            app.map_ui_resource("ui://report/{id}", "report", |id: String| async move {
                crate::types::TextResourceContents::new(format!("ui://report/{id}"), "<html>")
            });

            let (templates, _) = app
                .options
                .into_runtime()
                .list_resource_templates_page(None, 10);

            assert_eq!(templates.len(), 1);
            assert_eq!(
                templates[0].mime.as_deref(),
                Some(crate::types::APP_MIME_TYPE)
            );
        }
    }
}
