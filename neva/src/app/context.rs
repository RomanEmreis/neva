//! Server runtime context utilities

use super::{
    handler::RequestHandler,
    options::{McpOptions, RuntimeMcpOptions},
};
use crate::error::{Error, ErrorCode};
use crate::transport::Sender;
use crate::types::notification::Notification;
#[cfg(feature = "legacy-spec")]
use crate::types::root::{ListRootsRequestParams, ListRootsResult};
#[cfg(feature = "legacy-spec")]
use crate::types::sampling::{CreateMessageRequestParams, CreateMessageResult};
#[cfg(not(feature = "legacy-spec"))]
use crate::types::{
    RequestId, SubscriptionFilter, SubscriptionsAcknowledgedNotificationParams,
    SubscriptionsListenResult,
};
use crate::{
    middleware::{MwContext, Next, ReplyClaim},
    shared::{IntoArgs, RequestQueue},
    transport::TransportProtoSender,
    types::{
        CallToolRequestParams, CallToolResponse, GetPromptRequestParams, GetPromptResult, Message,
        Prompt, ReadResourceRequestParams, ReadResourceResult, Request, Resource, Response, Tool,
        ToolResult, ToolUse, Uri,
        elicitation::{ElicitRequestParams, ElicitResult},
    },
};

// `RequestId` is only referenced by the server->client request paths (legacy
// elicitation/sampling) and the task API; under the stateless 2026-07-28 build without
// tasks it is unused -- including in tests, whose `RequestId` uses live in
// modules carrying those very same gates.
#[cfg(any(feature = "legacy-spec", feature = "tasks"))]
#[cfg(feature = "legacy-spec")]
use crate::types::RequestId;
use std::{
    collections::HashMap,
    fmt::{Debug, Formatter},
    sync::Arc,
    time::Duration,
};
use tokio::time::timeout;

use crate::auth::Claims;
#[cfg(feature = "http-server")]
use crate::transport::http::core::auth::RequiredClaims;
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
use crate::types::{
    CancelTaskRequestParams, Cursor, GetTaskPayloadRequestParams, GetTaskRequestParams,
    ListTasksRequestParams, ListTasksResult, TaskPayload,
};
#[cfg(feature = "tasks")]
use crate::{
    shared::Either,
    types::{CreateTaskResult, Task, tool::TaskSupport},
};
#[cfg(feature = "http-server")]
use http::HeaderMap;
#[cfg(feature = "tasks")]
#[cfg(feature = "legacy-spec")]
use serde::de::DeserializeOwned;
#[cfg(feature = "di")]
use volga_di::Container;

#[cfg(feature = "tasks")]
pub(crate) type ToolOrTaskResponse = Either<CreateTaskResult, CallToolResponse>;

type RequestHandlers = HashMap<String, RequestHandler<Response>>;

pub mod api;
mod effects;
mod interaction;
mod listen;
mod primitives;
mod tasks;

#[cfg(not(feature = "legacy-spec"))]
pub(crate) use effects::MrtrCtx;
#[cfg(all(not(feature = "legacy-spec"), feature = "tasks"))]
pub use tasks::TaskContext;
#[cfg(all(not(feature = "legacy-spec"), feature = "tasks"))]
pub(crate) use tasks::TaskExec;

/// The execution substrate the current 2026-07-28 dispatch is running on. Elicitation
/// and the `once`/`memo`/`on_commit` helpers dispatch on this so the stateless
/// MRTR machinery and the stateful task machinery never mix: a bare call uses
/// `requestState` re-run, a task-augmented call suspends a live background
/// future. The two are different substrates, not one with a flag.
#[cfg(not(feature = "legacy-spec"))]
#[derive(Clone, Default)]
pub(crate) enum ExecMode {
    /// Not an elicitable dispatch (or no special execution context).
    #[default]
    None,

    /// Stateless MRTR call: progress lives in the encrypted `requestState` and
    /// the handler re-runs each round.
    Mrtr(Arc<MrtrCtx>),

    /// Stateful task-augmented call: the tool runs in a background future that
    /// genuinely suspends on the task tracker. Carries no MRTR key /
    /// `requestState` / replay log -- the task tracker is the held state.
    #[cfg(feature = "tasks")]
    Task(Arc<TaskExec>),
}

/// Represents a Server runtime
#[derive(Clone)]
pub(crate) struct ServerRuntime {
    /// Represents MCP server options
    options: RuntimeMcpOptions,

    /// Represents registered request handlers
    handlers: Arc<RequestHandlers>,

    /// Represents a queue of pending requests
    pending: RequestQueue,

    /// Represents a sender that depends on selected transport protocol
    sender: TransportProtoSender,

    /// Global middlewares entrypoint
    mw_start: Option<Next>,

    /// Represents a DI container
    #[cfg(feature = "di")]
    pub(crate) container: Container,

    /// How many in-process tool calls deep this runtime answers: none for a
    /// transport, one more for each `LocalTools` call made inside another.
    #[cfg(feature = "svir")]
    depth: usize,
}

/// The request a handler is serving and the server it runs on.
///
/// A handler takes it as an argument. Through it the handler reaches the server's tools,
/// prompts and resources ([`tools`](Self::tools), [`resources`](Self::resources),
/// [`prompts`](Self::prompts)), asks the client for input ([`elicit`](Self::elicit)), reads the
/// caller's identity ([`claims`](Self::claims)) and resolves services.
///
/// # Example
/// ```no_run
/// use neva::{App, Context};
///
/// let mut app = App::new();
///
/// app.map_tool("tool_count", |ctx: Context| async move {
///     ctx.tools().list().await.len().to_string()
/// });
/// ```
#[derive(Clone)]
pub struct Context {
    /// The session the request belongs to, if the transport has one.
    pub session_id: Option<uuid::Uuid>,

    /// The HTTP headers of the current request.
    #[cfg(feature = "http-server")]
    pub headers: HeaderMap,

    /// Type-erased JWT/auth claims of the current request.
    ///
    /// Inserted by the HTTP engine. Any type implementing [`Claims`]
    /// works -- neva's `DefaultClaims`, or a custom claims struct from a
    /// custom engine adapter.
    #[cfg(feature = "http-server")]
    pub(crate) claims: Option<Arc<dyn Claims>>,

    /// Represents MCP server options
    pub(crate) options: RuntimeMcpOptions,

    /// Represents a queue of pending requests
    ///
    /// Only read by [`Context::send_request`] (server->client requests), which
    /// the stateless 2026-07-28 build does not use.
    #[cfg_attr(not(feature = "legacy-spec"), allow(dead_code))]
    pending: RequestQueue,

    /// Represents a sender that depends on selected transport protocol
    ///
    /// See [`Self::pending`] for why this is dead under MCP 2026-07-28.
    #[cfg_attr(not(feature = "legacy-spec"), allow(dead_code))]
    sender: TransportProtoSender,

    /// Represents a timeout for the current request
    timeout: Duration,

    /// Execution substrate for this dispatch (set by the server dispatch layer:
    /// `Mrtr` for a stateless elicitable call, `Task` for a background
    /// task-augmented call, `None` otherwise).
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) exec: ExecMode,

    /// What the caller declared it can answer, read off this request's `_meta`.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) client_capabilities: crate::types::mrtr::ClientMrtrCapabilities,

    /// The extensions the caller declared, read off this request's `_meta`.
    ///
    /// Shared rather than owned: a context is cloned into every task and
    /// middleware that touches the request, and the map never changes.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) client_extensions: Option<Arc<HashMap<String, serde_json::Value>>>,

    /// Represents a DI scope
    #[cfg(feature = "di")]
    pub(crate) scope: Option<Container>,

    /// The runtime this request runs on, for a toolbox of the server's own
    /// tools handed to a model from inside a handler.
    #[cfg(feature = "svir")]
    pub(crate) runtime: Option<ServerRuntime>,

    /// The tool whose call this context serves, which a toolbox taken from it
    /// leaves out: offered to the model, it would start the loop over inside
    /// the call still running it.
    #[cfg(feature = "svir")]
    pub(crate) tool: Option<String>,
}

impl Debug for Context {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("session_id", &self.session_id)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl ServerRuntime {
    /// Creates a new server runtime
    pub(crate) fn new(
        sender: TransportProtoSender,
        mut options: McpOptions,
        handlers: RequestHandlers,
        #[cfg(feature = "di")] container: Container,
    ) -> Self {
        let middlewares = options.middlewares.take();
        Self {
            pending: RequestQueue::new(),
            handlers: Arc::new(handlers),
            options: options.into_runtime(),
            mw_start: middlewares.and_then(|mw| mw.compose()),
            sender,
            #[cfg(feature = "di")]
            container,
            #[cfg(feature = "svir")]
            depth: 0,
        }
    }

    /// Provides a [`RuntimeMcpOptions`]
    pub(crate) fn options(&self) -> RuntimeMcpOptions {
        self.options.clone()
    }

    /// Provides the current connections sender
    pub(crate) fn sender(&self) -> TransportProtoSender {
        self.sender.clone()
    }

    /// Provides the counter of messages currently inside the middleware
    /// pipeline, which the shutdown drain waits on.
    #[cfg(not(feature = "legacy-spec"))]
    pub(crate) fn in_flight(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        self.options.in_flight()
    }

    /// Returns a clone of this runtime with its sender replaced by `sender`.
    ///
    /// Used by `execute_batch` to give each batch request an intercepted sender
    /// so responses are captured into a channel instead of sent to the transport.
    pub(crate) fn with_sender(mut self, sender: TransportProtoSender) -> Self {
        self.sender = sender;
        self
    }

    /// This runtime, answering a call `depth` in-process calls deep.
    #[cfg(feature = "svir")]
    pub(crate) fn nested(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }

    /// How many in-process calls deep this runtime answers.
    #[cfg(feature = "svir")]
    pub(crate) fn depth(&self) -> usize {
        self.depth
    }

    /// Provides a hash map of registered request handlers
    pub(crate) fn request_handlers(&self) -> Arc<RequestHandlers> {
        self.handlers.clone()
    }

    /// Creates a new MCP request [`Context`]
    #[cfg(not(feature = "http-server"))]
    pub(crate) fn context(&self, session_id: Option<uuid::Uuid>) -> Context {
        Context {
            session_id,
            pending: self.pending.clone(),
            sender: self.sender.clone(),
            options: self.options.clone(),
            timeout: self.options.request_timeout,
            #[cfg(not(feature = "legacy-spec"))]
            exec: ExecMode::None,
            #[cfg(not(feature = "legacy-spec"))]
            client_capabilities: Default::default(),
            #[cfg(not(feature = "legacy-spec"))]
            client_extensions: None,
            #[cfg(feature = "di")]
            scope: None,
            #[cfg(feature = "svir")]
            runtime: Some(self.clone()),
            #[cfg(feature = "svir")]
            tool: None,
        }
    }

    /// Creates a new MCP request [`Context`]
    #[cfg(feature = "http-server")]
    pub(crate) fn context(
        &self,
        session_id: Option<uuid::Uuid>,
        headers: HeaderMap,
        claims: Option<Arc<dyn Claims>>,
    ) -> Context {
        Context {
            session_id,
            headers,
            claims,
            pending: self.pending.clone(),
            sender: self.sender.clone(),
            options: self.options.clone(),
            timeout: self.options.request_timeout,
            #[cfg(not(feature = "legacy-spec"))]
            exec: ExecMode::None,
            #[cfg(not(feature = "legacy-spec"))]
            client_capabilities: Default::default(),
            #[cfg(not(feature = "legacy-spec"))]
            client_extensions: None,
            #[cfg(feature = "di")]
            scope: None,
            #[cfg(feature = "svir")]
            runtime: Some(self.clone()),
            #[cfg(feature = "svir")]
            tool: None,
        }
    }

    /// Provides a "queue" of pending requests
    pub(crate) fn pending_requests(&self) -> &RequestQueue {
        &self.pending
    }

    /// Runs `msg` through the middleware pipeline.
    ///
    /// The dispatcher at the end of the pipeline sends a request's reply. A
    /// request that a middleware answers without letting it get there -- or
    /// whose dispatcher it stopped waiting for before the reply was out -- is
    /// answered here instead, with what the pipeline returned. Exactly one of
    /// the two sends: see [`ReplyClaim`].
    pub(crate) async fn execute(self, msg: Message) {
        let Some(mw_start) = self.mw_start.clone() else {
            return;
        };

        let owed = match &msg {
            Message::Request(req) => Some(req.session_id),
            _ => None,
        };
        let sender = self.sender.clone();
        let options = self.options();
        let ctx = MwContext::msg(msg, self);
        let reply = ctx.reply.clone();

        let answer = mw_start(ctx).await;

        let Some(session_id) = owed else {
            return;
        };
        let Some(claim) = ReplyClaim::take(reply) else {
            return;
        };
        let answer = super::dispatch::outgoing(answer, &options, session_id);
        let sent = sender.send(answer.into()).await;
        claim.keep();
        if let Err(_err) = sent {
            #[cfg(feature = "tracing")]
            tracing::error!(
                logger = "neva",
                error = format!("Error sending a middleware's response: {:?}", _err)
            );
        }
    }
}

impl Context {
    /// This context, serving a call of `tool`.
    #[cfg(feature = "svir")]
    #[inline]
    pub(crate) fn serving(mut self, tool: &str) -> Self {
        self.tool = Some(tool.to_owned());
        self
    }

    /// Sends the elicitation request to the client
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(feature = "server-macros")] {
    /// use neva::{
    ///     Context,
    ///     error::Error,
    ///     types::elicitation::ElicitRequestParams,
    ///     tool
    /// };
    ///
    /// #[tool]
    /// async fn generate_poem(ctx: Context, _topic: String) -> Result<String, Error> {
    ///     let params = ElicitRequestParams::form("What is the poem mood you'd like?")
    ///         .with_required("mood", "string")
    ///         .into();
    ///     let result = ctx.elicit(params).await?;
    ///     Ok(format!("{:?}", result.content))
    /// }
    /// # }
    /// ```
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub async fn elicit(&self, params: ElicitRequestParams) -> Result<ElicitResult, Error> {
        let related_task = params.related_task();

        if let Some(related_task) = related_task {
            let task_id = related_task.id;
            let mut id = task_id
                .as_str()
                .parse::<RequestId>()
                .expect("Invalid task id");

            if let Some(session_id) = self.session_id {
                id = id.concat(session_id.into());
            }

            // Released however the wait ends, this future being dropped
            // included.
            let (receiver, _slot) = self.pending.push_guarded(&id);

            self.options.tasks.set_result(&task_id, params);
            self.options.tasks.require_input(&task_id);

            let resp = match timeout(self.timeout, receiver).await {
                Ok(Ok(resp)) => resp,
                Ok(Err(_)) => {
                    self.options.tasks.fail(&task_id);
                    return Err(Error::new(
                        ErrorCode::InternalError,
                        "Response channel closed",
                    ));
                }
                Err(_) => {
                    self.options.tasks.fail(&task_id);
                    return Err(Error::new(ErrorCode::Timeout, "Request timed out"));
                }
            };

            self.options.tasks.reset(&task_id);

            return resp.into_result();
        }

        let method = crate::types::elicitation::commands::CREATE;
        let is_task_aug = params.is_task_augmented();
        let req = Request::new(
            Some(RequestId::Uuid(uuid::Uuid::new_v4())),
            method,
            Some(params),
        );

        self.send_maybe_task_augmented_request(req, is_task_aug)
            .await
    }

    /// Tells the client that the URL elicitation `id` has been completed.
    ///
    /// Removed in MCP 2026-07-28; available only under `legacy-spec`.
    #[cfg(feature = "legacy-spec")]
    pub async fn complete_elicitation(&self, id: impl Into<String>) -> Result<(), Error> {
        let params = serde_json::to_value(
            crate::types::elicitation::ElicitationCompleteParams::new(id),
        )
        .ok();
        self.send_notification(crate::types::elicitation::commands::COMPLETE, params)
            .await
    }

    /// Tells the client that the task `id` changed.
    ///
    /// The notification carries the same `DetailedTask` that `tasks/get` answers with,
    /// including its `inputRequests`, `result` or `error`.
    ///
    /// # Errors
    /// if no task `id` exists.
    #[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
    pub async fn task_changed(&self, id: &str) -> Result<(), Error> {
        let task = self.options.tasks.get_state(id)?;
        let params = serde_json::to_value(task).ok();
        self.send_notification(crate::types::task::commands::STATUS, params)
            .await
    }

    /// Tells the client that the status of the task `id` changed.
    ///
    /// # Errors
    /// if no task `id` exists.
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub async fn task_changed(&self, id: &str) -> Result<(), Error> {
        let task = self.options.tasks.get_status(id)?;
        let params = serde_json::to_value(task).ok();
        self.send_notification(crate::types::task::commands::STATUS, params)
            .await
    }

    /// Sets the DI scope that [`resolve`](Self::resolve) and
    /// [`resolve_shared`](Self::resolve_shared) take services from.
    ///
    /// The server sets one for every request it dispatches.
    #[inline]
    #[cfg(feature = "di")]
    pub fn with_scope(mut self, scope: Container) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Returns a clone of the service `T` registered on the [`App`](crate::App).
    ///
    /// A `T` that is not `Clone` is taken with [`resolve_shared`](Self::resolve_shared).
    ///
    /// # Errors
    /// if `T` is not registered or cannot be built, or the context has no DI scope.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, Context, error::Error};
    ///
    /// #[derive(Clone)]
    /// struct Config {
    ///     units: &'static str,
    /// }
    ///
    /// let mut app = App::new()
    ///     .add_singleton(Config { units: "metric" });
    ///
    /// app.map_tool("units", |ctx: Context| async move {
    ///     let config: Config = ctx.resolve()?;
    ///     Ok::<_, Error>(config.units)
    /// });
    /// ```
    #[inline]
    #[cfg(feature = "di")]
    pub fn resolve<T: Send + Sync + Clone + 'static>(&self) -> Result<T, Error> {
        self.scope
            .as_ref()
            .ok_or_else(|| Error::new(ErrorCode::InternalError, "DI scope is not set"))?
            .resolve::<T>()
            .map_err(Into::into)
    }

    /// Returns the service `T` registered on the [`App`](crate::App), shared through an
    /// [`Arc`].
    ///
    /// # Errors
    /// if `T` is not registered or cannot be built, or the context has no DI scope.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, Context, error::Error};
    ///
    /// struct Database;
    ///
    /// impl Database {
    ///     fn count(&self) -> usize { 42 }
    /// }
    ///
    /// let mut app = App::new()
    ///     .add_singleton(Database);
    ///
    /// app.map_tool("count", |ctx: Context| async move {
    ///     let db = ctx.resolve_shared::<Database>()?;
    ///     Ok::<_, Error>(db.count().to_string())
    /// });
    /// ```
    #[inline]
    #[cfg(feature = "di")]
    pub fn resolve_shared<T: Send + Sync + 'static>(&self) -> Result<Arc<T>, Error> {
        self.scope
            .as_ref()
            .ok_or_else(|| Error::new(ErrorCode::InternalError, "DI scope is not set"))?
            .resolve_shared::<T>()
            .map_err(Into::into)
    }

    /// The claims of the caller's access token: who is calling, and what the
    /// token grants them.
    ///
    /// `None` when there is no authenticated caller: a server without
    /// bearer auth, or one built without an HTTP transport, where this
    /// always answers `None` and handler code builds the same.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let mut app = App::new();
    /// app.map_tool("remember", |ctx: Context, fact: String| async move {
    ///     let Some(caller) = ctx.claims() else {
    ///         return Err(Error::new(ErrorCode::InvalidRequest, "no authenticated caller"));
    ///     };
    ///     // A subject is unique only within its issuer: key per-user data by both.
    ///     let owner = (caller.issuer(), caller.subject());
    ///     Ok(format!("{owner:?} remembers {fact}"))
    /// });
    /// ```
    #[inline]
    pub fn claims(&self) -> Option<&dyn Claims> {
        #[cfg(feature = "http-server")]
        {
            self.claims.as_deref()
        }
        #[cfg(not(feature = "http-server"))]
        {
            None
        }
    }

    #[inline]
    #[cfg(feature = "http-server")]
    fn validate_claims(&self, required: &RequiredClaims) -> Result<(), Error> {
        required.validate(self.claims.as_deref())
    }

    #[inline]
    #[cfg(feature = "tasks")]
    fn ensure_tool_augmentation_support(
        &self,
        task_support: Option<TaskSupport>,
    ) -> Result<(), Error> {
        if !self.options.is_task_augmented_tool_call_supported() {
            return Err(Error::new(
                ErrorCode::MethodNotFound,
                "Server does not support task augmented tool calls",
            ));
        }
        let Some(task_support) = task_support else {
            return Err(Error::new(
                ErrorCode::MethodNotFound,
                "Tool does not support task augmented calls",
            ));
        };
        if task_support == TaskSupport::Forbidden {
            return Err(Error::new(
                ErrorCode::MethodNotFound,
                "Tool forbid task augmented calls",
            ));
        }
        Ok(())
    }

    #[inline]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    async fn send_maybe_task_augmented_request<T: DeserializeOwned>(
        &self,
        req: Request,
        is_task_aug: bool,
    ) -> Result<T, Error> {
        if is_task_aug {
            let result = self.send_request(req).await?.into_result()?;

            crate::shared::wait_to_completion(self, result).await
        } else {
            self.send_request(req).await?.into_result()
        }
    }

    /// Sends a [`Request`] to a client
    ///
    /// Server->client requests (legacy elicitation/sampling/roots and the task
    /// API). The stateless 2026-07-28 transport has no out-of-band server->client
    /// channel, so this is unused there.
    #[inline]
    #[cfg_attr(not(feature = "legacy-spec"), allow(dead_code))]
    async fn send_request(&self, mut req: Request) -> Result<Response, Error> {
        if let Some(session_id) = self.session_id {
            req.session_id = Some(session_id);
        }

        let id = req.full_id();
        // Released however the wait ends: a failed send, the timeout, or this
        // future being dropped -- a handler cancelled mid-request, say.
        let (receiver, _slot) = self.pending.push_guarded(&id);
        self.sender.send(req.into()).await?;

        match timeout(self.timeout, receiver).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err(Error::new(
                ErrorCode::InternalError,
                "Response channel closed",
            )),
            Err(_) => Err(Error::new(ErrorCode::Timeout, "Request timed out")),
        }
    }

    /// Sends a notification to a client.
    ///
    /// Under MCP 2026-07-28 the only server->client channel is a
    /// `subscriptions/listen` stream, so a subscribable notification
    /// (`tools`/`prompts`/`resources` list-changed and `resources/updated`) is
    /// fanned out to every stream whose filter admits it. The rest -- progress,
    /// task status, elicitation -- are request-scoped and have no subscription
    /// to travel on.
    ///
    /// With a
    /// [`NotificationBus`](crate::app::notification_bus::NotificationBus)
    /// installed the fan-out goes through the bus instead, and comes back to
    /// every instance -- this one included -- through the drain task
    /// `App::run` spawns. That is one code path rather than two, at the cost of
    /// a round trip the local case does not otherwise pay; the default is no
    /// bus, which delivers straight to the local registry.
    #[inline]
    async fn send_notification(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<(), Error> {
        #[cfg(not(feature = "legacy-spec"))]
        {
            if !crate::types::subscription::is_subscribable(method) {
                // Not a type a client can subscribe to. Surface it once at debug so
                // a server author who expects a push isn't silently misled.
                #[cfg(feature = "tracing")]
                tracing::debug!(
                    method,
                    "notification is not deliverable under MCP 2026-07-28: no subscription carries this type"
                );
                return Ok(());
            }

            match self.options.notification_bus() {
                // `params` is moved rather than cloned here, and `method` is a
                // `&'static str` constant at every call site, so a bus costs
                // one small allocation on top of its own round trip.
                Some(bus) => {
                    bus.publish(crate::app::notification_bus::BusNotification::new(
                        method, params,
                    ))
                    .await
                }
                None => {
                    self.options
                        .subscriptions()
                        .broadcast(method, params.as_ref());
                }
            }
            Ok(())
        }
        #[cfg(feature = "legacy-spec")]
        {
            let mut notification = Notification::new(method, params);
            if let Some(session_id) = self.session_id {
                notification.session_id = Some(session_id);
            }
            self.sender.send(notification.into()).await
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::App;
    use crate::error::{Error, ErrorCode};
    use crate::middleware::{MwContext, Next};
    use crate::transport::TransportProtoSender;
    use crate::types::notification::Notification;
    use crate::types::{Message, MessageEnvelope, Request, RequestId, Response};
    use std::future::Future;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::sync::Notify;

    /// Runs `msg` through `app`'s pipeline and returns every reply sent for it.
    async fn replies(app: App, msg: Message) -> Vec<Response> {
        replies_then(app, msg, || async {}).await
    }

    /// [`replies`], once `then` has run as well: whatever the pipeline left
    /// running gets to send before the replies are counted.
    async fn replies_then<F, R>(mut app: App, msg: Message, then: F) -> Vec<Response>
    where
        F: FnOnce() -> R,
        R: Future<Output = ()>,
    {
        let sent: Arc<Mutex<Vec<MessageEnvelope>>> = Arc::default();
        app.prepare();
        app.compose_pipeline();
        let runtime = app.build_runtime(TransportProtoSender::BatchCollect {
            real_sender: Arc::new(TransportProtoSender::None),
            responses: sent.clone(),
        });

        runtime.execute(msg).await;
        then().await;

        let sent = std::mem::take(&mut *sent.lock().expect("replies"));
        sent.into_iter()
            .filter_map(|envelope| match envelope {
                MessageEnvelope::Response(resp) => Some(resp),
                _ => None,
            })
            .collect()
    }

    /// A `tools/call` of `tool`, with the `_meta` MCP 2026-07-28 requires.
    fn call(tool: &str) -> Request {
        #[cfg_attr(feature = "legacy-spec", allow(unused_mut))]
        let mut params = serde_json::json!({ "name": tool, "arguments": {} });
        #[cfg(not(feature = "legacy-spec"))]
        {
            params["_meta"] = serde_json::json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        }
        Request::new(
            Some(RequestId::Number(1)),
            crate::types::tool::commands::CALL,
            Some(params),
        )
    }

    fn app() -> App {
        let mut app = App::new();
        app.map_tool("ping", || async { "pong" });
        app
    }

    fn refused(ctx: &MwContext) -> Response {
        Response::error(
            ctx.id(),
            Error::new(ErrorCode::InvalidRequest, "refused by middleware"),
        )
    }

    #[tokio::test]
    async fn a_request_a_middleware_answers_gets_that_answer() {
        let app = app().wrap(|ctx: MwContext, _: Next| async move { refused(&ctx) });
        let session = uuid::Uuid::new_v4();
        let mut req = call("ping");
        req.session_id = Some(session);

        let replies = replies(app, Message::Request(req)).await;

        let [Response::Err(err)] = replies.as_slice() else {
            panic!("one error reply expected, got {replies:?}");
        };
        assert_eq!(err.id, RequestId::Number(1));
        assert_eq!(err.error.message, "refused by middleware");
        // The transport matches a reply to its request by session and id.
        assert_eq!(replies[0].session_id(), Some(&session));
    }

    #[tokio::test]
    async fn a_request_that_reaches_its_handler_is_answered_once_by_it() {
        // What a middleware returns once it has called `next` is not sent:
        // the handler's reply already was.
        let app = app().wrap(|ctx: MwContext, next: Next| async move {
            let id = ctx.id();
            next(ctx).await;
            Response::error(id, Error::new(ErrorCode::InternalError, "replaced"))
        });

        let replies = replies(app, Message::Request(call("ping"))).await;

        let [Response::Ok(ok)] = replies.as_slice() else {
            panic!("one reply from the handler expected, got {replies:?}");
        };
        assert_eq!(ok.result["content"][0]["text"], "pong", "{:?}", ok.result);
    }

    #[tokio::test]
    async fn a_middleware_that_stops_waiting_for_next_gets_its_answer_sent() {
        // The timeout drops the dispatcher before the handler is done, and so
        // before any reply is out: the middleware's answer is the reply.
        let mut app = App::new();
        app.map_tool("slow", || async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "late"
        });
        let app = app.wrap(|ctx: MwContext, next: Next| async move {
            let id = ctx.id();
            match tokio::time::timeout(Duration::from_millis(20), next(ctx)).await {
                Ok(resp) => resp,
                Err(_) => Response::error(id, Error::new(ErrorCode::InternalError, "timed out")),
            }
        });

        let replies = replies(app, Message::Request(call("slow"))).await;

        let [Response::Err(err)] = replies.as_slice() else {
            panic!("the middleware's answer expected, got {replies:?}");
        };
        assert_eq!(err.error.message, "timed out");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_let_through_without_waiting_is_answered_once() {
        // The middleware leaves the handler running on a task of its own and
        // answers once the handler has started -- so the dispatcher is well
        // under way, on another thread -- but before it is done. Its answer is
        // ready first and goes out; the handler's, when it comes, finds the
        // reply taken.
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut app = App::new();
        app.map_tool("held", {
            let (started, release) = (started.clone(), release.clone());
            move || {
                let (started, release) = (started.clone(), release.clone());
                async move {
                    started.notify_one();
                    release.notified().await;
                    "pong"
                }
            }
        });

        let running: Arc<Mutex<Option<tokio::task::JoinHandle<Response>>>> = Arc::default();
        let app = app.wrap({
            let running = running.clone();
            move |ctx: MwContext, next: Next| {
                let (running, started) = (running.clone(), started.clone());
                async move {
                    let id = ctx.id();
                    let handler = tokio::spawn(next(ctx));
                    *running.lock().expect("running") = Some(handler);
                    started.notified().await;
                    Response::error(id, Error::new(ErrorCode::InternalError, "accepted"))
                }
            }
        });

        let replies = replies_then(app, Message::Request(call("held")), || async move {
            release.notify_one();
            let handler = running.lock().expect("running").take();
            if let Some(handler) = handler {
                handler.await.expect("handler");
            }
        })
        .await;

        let [Response::Err(err)] = replies.as_slice() else {
            panic!("one reply expected, got {replies:?}");
        };
        assert_eq!(err.error.message, "accepted");
    }

    #[cfg(not(feature = "legacy-spec"))]
    #[tokio::test]
    async fn a_middleware_answer_is_stamped_like_any_result() {
        let app = app().wrap(|ctx: MwContext, _: Next| async move {
            // Built by hand, as a proxied result is: no discriminator and no
            // server identity.
            let result = serde_json::json!({
                "jsonrpc": "2.0",
                "id": ctx.id(),
                "result": { "content": [] }
            });
            Response::Ok(serde_json::from_value(result).expect("result"))
        });

        let replies = replies(app, Message::Request(call("ping"))).await;

        let [Response::Ok(ok)] = replies.as_slice() else {
            panic!("one result expected, got {replies:?}");
        };
        assert_eq!(ok.result["resultType"], "complete", "{:?}", ok.result);
        assert!(
            ok.result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"].is_string(),
            "{:?}",
            ok.result
        );
    }

    #[tokio::test]
    async fn a_notification_a_middleware_stops_gets_no_reply() {
        let app = app().wrap(|ctx: MwContext, _: Next| async move { refused(&ctx) });
        let notification = Notification::new("notifications/initialized", None);

        let replies = replies(app, Message::Notification(notification)).await;

        assert!(replies.is_empty(), "{replies:?}");
    }
}
