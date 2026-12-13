//! Types used by the MCP protocol
//!
//! See the [specification](https://github.com/modelcontextprotocol/specification) for details

use crate::SDK_NAME;
use crate::types::notification::Notification;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt::Display;

#[cfg(feature = "server")]
use crate::{app::handler::RequestParams, app::options::McpOptions};
#[cfg(all(feature = "server", not(feature = "legacy-spec")))]
use crate::{
    app::handler::{FromHandlerParams, HandlerParams},
    error::Error,
};

#[cfg(feature = "server")]
pub use request::FromRequest;

#[cfg(feature = "http-server")]
use {crate::auth::Claims, http::HeaderMap, std::sync::Arc};

#[cfg(feature = "legacy-spec")]
pub use capabilities::LoggingCapability;
#[cfg(not(feature = "legacy-spec"))]
pub use capabilities::RequestClientCapabilities;
#[cfg(any(feature = "legacy-spec", feature = "client"))]
pub use capabilities::RootsCapability;
pub use capabilities::{
    ClientCapabilities, CompletionsCapability, ElicitationCapability, ElicitationFormCapability,
    ElicitationUrlCapability, PromptsCapability, ResourcesCapability, ServerCapabilities,
    ToolsCapability,
};
#[cfg(any(feature = "legacy-spec", feature = "client"))]
pub use capabilities::{SamplingCapability, SamplingContextCapability, SamplingToolsCapability};
pub use completion::{Argument, CompleteRequestParams, CompleteResult, Completion};
pub use content::{
    AudioContent, Content, EmbeddedResource, ImageContent, ResourceLink, TextContent, ToolResult,
    ToolUse,
};
pub use cursor::{Cursor, Page, Pagination};
#[cfg(feature = "server")]
pub use helpers::extract::{ArgNames, FromHandlerArgs};
pub use helpers::{Json, Meta, PropertyType};
pub use reference::Reference;
pub use request::{Request, RequestId, RequestParamsMeta};
#[cfg(not(feature = "legacy-spec"))]
pub use response::ResultType;
/// Stamps the mandatory `resultType: "complete"` on a result that does not
/// already carry a discriminator, for the paths that do not build a
/// [`Response`] to get it (a task's stored terminal result).
#[cfg(all(feature = "server", feature = "tasks", not(feature = "legacy-spec")))]
pub(crate) use response::tag_complete;
pub use response::{ErrorDetails, IntoResponse, Response};

#[cfg(feature = "tasks")]
pub use capabilities::{ClientTasksCapability, ServerTasksCapability};
// The sub-capability tree is gone in MCP 2026-07-28: the Tasks extension
// capability is an empty object, with support implied by advertising it.
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
pub use capabilities::{
    ClientTaskRequestsCapability, ElicitationCreateTaskCapability, ElicitationTaskCapability,
    ServerTaskRequestsCapability, TaskCancellationCapability, TaskListCapability,
    ToolsCallTaskCapability, ToolsTaskCapability,
};
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
pub use capabilities::{SamplingCreateMessageTaskCapability, SamplingTaskCapability};

pub use tool::{
    CallToolRequestParams, CallToolResponse, ListToolsRequestParams, ListToolsResult, Tool,
    ToolAnnotations,
};

#[cfg(feature = "legacy-spec")]
pub use tool::ToolSchema;

#[cfg(feature = "server")]
pub use resource::ReadResourceHandler;

#[cfg(feature = "server")]
pub use tool::ToolHandler;

/// The MCP schema type for tool input and output schemas.
///
/// Under `legacy-spec` this resolves to the typed [`tool::ToolSchema`] struct
/// (a small Draft 7-ish subset).
///
/// In the default build it resolves to
/// [`schema_2020::InputSchema`] (a Value-shaped JSON Schema 2020-12 wrapper),
/// matching the MCP 2026-07-28 requirement that tool schemas carry
/// full JSON Schema 2020-12 documents.
///
/// Use this alias in code that constructs or accepts tool schemas -- it lets
/// the same call site compile on both feature sets. Both backing types
/// implement [`Default`], serde derive, and the relevant
/// `From<serde_json::Value>` / `From<schemars::Schema>` conversions, so a
/// single call path works under either flag.
///
/// # Examples
///
/// ```
/// # use neva::types::ToolInputSchema;
/// let schema = ToolInputSchema::default();
/// # let _ = schema;
/// ```
#[cfg(feature = "legacy-spec")]
pub type ToolInputSchema = tool::ToolSchema;

/// The MCP schema type for tool input and output schemas.
///
/// See the `legacy-spec` definition above for the full doc -- in the default
/// (MCP 2026-07-28) build this alias resolves to
/// [`schema_2020::InputSchema`].
///
/// # Examples
///
/// ```
/// # use neva::types::ToolInputSchema;
/// let schema = ToolInputSchema::default();
/// # let _ = schema;
/// ```
#[cfg(not(feature = "legacy-spec"))]
pub type ToolInputSchema = schema_2020::InputSchema;

#[cfg(feature = "legacy-spec")]
pub use elicitation::ElicitationCompleteParams;
pub use elicitation::{
    ElicitRequestFormParams, ElicitRequestParams, ElicitRequestUrlParams, ElicitResult,
    ElicitationAction, ElicitationMode, UrlElicitationRequiredError,
};
pub use prompt::{
    GetPromptRequestParams, GetPromptResult, ListPromptsRequestParams, ListPromptsResult, Prompt,
    PromptArgument, PromptMessage,
};
#[cfg(any(feature = "legacy-spec", feature = "client"))]
pub use resource::UnsubscribeRequestParams;
pub use resource::{
    BlobResourceContents, ListResourceTemplatesRequestParams, ListResourceTemplatesResult,
    ListResourcesRequestParams, ListResourcesResult, ReadResourceRequestParams, ReadResourceResult,
    Resource, ResourceContents, ResourceTemplate, SubscribeRequestParams, TextResourceContents,
    Uri,
};
#[cfg(any(feature = "legacy-spec", feature = "client"))]
pub use sampling::{
    CreateMessageRequestParams, CreateMessageResult, SamplingMessage, StopReason, ToolChoice,
    ToolChoiceMode,
};
pub use schema::{
    BooleanSchema, LegacyTitledEnumSchema, NumberSchema, Schema, StringFormat, StringSchema,
    TitledMultiSelectEnumSchema, TitledSingleSelectEnumSchema, UntitledMultiSelectEnumSchema,
    UntitledSingleSelectEnumSchema,
};
#[cfg(not(feature = "legacy-spec"))]
pub use subscription::{
    SUBSCRIPTION_ID_KEY, SubscriptionFilter, SubscriptionMeta,
    SubscriptionsAcknowledgedNotificationParams, SubscriptionsListenRequestParams,
    SubscriptionsListenResult,
};

pub use icon::{Icon, IconSize, IconTheme};

#[cfg(feature = "tasks")]
pub use task::{
    CancelTaskRequestParams, CreateTaskResult, GetTaskRequestParams, RelatedTaskMetadata, Task,
    TaskMetadata, TaskPayload, TaskStatus,
};
#[cfg(all(feature = "tasks", not(feature = "legacy-spec")))]
pub use task::{CreateTaskTag, DetailedTask, UpdateTaskRequestParams};
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
pub use task::{GetTaskPayloadRequestParams, ListTasksRequestParams, ListTasksResult};

#[cfg(feature = "server")]
pub use prompt::PromptHandler;

pub use progress::ProgressToken;
#[cfg(any(feature = "legacy-spec", feature = "client"))]
pub use root::Root;

#[cfg(not(feature = "legacy-spec"))]
pub use cache::CacheScope;

#[cfg(feature = "apps")]
pub use apps::{
    APP_MIME_TYPE, APPS_EXTENSION_ID, AppsCapability, UI_SCHEME, UiCsp, UiPermissions,
    UiResourceMeta, UiToolMeta, UiVisibility, is_ui_uri,
};

#[cfg(feature = "apps")]
pub mod apps;
#[cfg(not(feature = "legacy-spec"))]
pub mod cache;
mod capabilities;
pub mod completion;
mod content;
pub mod cursor;
mod decode;
pub mod elicitation;
pub(crate) mod helpers;
mod icon;
#[cfg(not(feature = "legacy-spec"))]
pub mod mrtr;
pub mod notification;
mod progress;
pub mod prompt;
mod reference;
mod request;
pub mod resource;
mod response;
// Under MCP 2026-07-28 these are no longer capability-driven server->client requests,
// but the types did not go away: they are the params/results of the deprecated
// `roots/list` and `sampling/createMessage` MRTR input-request kinds (#85), so
// both peers need them in every build.
pub mod root;
pub mod sampling;
mod schema;
pub mod schema_2020;
#[cfg(not(feature = "legacy-spec"))]
pub mod subscription;
#[cfg(feature = "tasks")]
pub mod task;
pub mod tool;

pub(super) const JSONRPC_VERSION: &str = "2.0";

/// Represents a JSON RPC message that could be either [`Request`] or [`Response`] or [`Notification`] or a [`MessageBatch`]
///
/// # Decoding
///
/// A message is read in one pass: its members are read once, and which of
/// them are present picks the variant. A JSON array is a [`MessageBatch`]. An
/// object is the first of [`Request`], a successful [`Response`], an error
/// [`Response`] and [`Notification`] whose members it has: so an `id` of
/// `null` is still a request's, and an object carrying both `method` and
/// `result` is a request when its `id` can be one. Unknown members are
/// ignored.
///
/// Broken JSON fails as a syntax error wherever it is; JSON that is not a
/// message fails as a data error. The transports tell `ParseError` from
/// `InvalidRequest` by exactly that.
///
/// # Examples
///
/// ```
/// use neva::types::Message;
///
/// let msg: Message = serde_json::from_str(r#"{"jsonrpc":"2.0","method":"ping"}"#).unwrap();
/// assert!(msg.is_notification());
///
/// let msg: Message = serde_json::from_str(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).unwrap();
/// assert!(msg.is_request());
/// ```
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Message {
    /// See [`Request`]
    Request(Request),

    /// See [`Response`]
    Response(Response),

    /// See [`Notification`]
    Notification(Notification),

    /// See [`MessageBatch`]
    Batch(MessageBatch),
}

/// Represents a single JSON-RPC message inside a batch.
/// Batches cannot be nested, so [`Message::Batch`] is excluded.
///
/// Decoded the way a [`Message`] object is.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum MessageEnvelope {
    /// See [`Request`]
    Request(Request),

    /// See [`Response`]
    Response(Response),

    /// See [`Notification`]
    Notification(Notification),
}

/// Represents a non-empty JSON-RPC 2.0 batch.
///
/// A batch is a JSON array of [`MessageEnvelope`] items sent in a single
/// transport write. The server processes all requests in parallel and
/// replies with a single batch response array.
///
/// # Invariant
/// A batch must contain at least one item. Constructing or deserializing
/// an empty batch returns an error.
#[derive(Debug, Clone)]
pub struct MessageBatch {
    /// Per-batch correlation identifier. Never sent over the wire.
    ///
    /// Auto-generated as a UUID on construction or deserialization.
    /// Combined with `session_id` in [`MessageBatch::full_id`] to give the
    /// HTTP transport a unique key for routing the response back to the
    /// correct waiting HTTP handler.
    pub(crate) id: RequestId,

    /// MCP session this batch belongs to. Never sent over the wire.
    ///
    /// Set by the HTTP transport layer, same as for [`Request`] and
    /// [`Notification`].
    pub(crate) session_id: Option<uuid::Uuid>,

    /// HTTP headers from the originating request. Never sent over the wire.
    ///
    /// Copied onto each inner [`Request`] in `execute_batch` so that
    /// middleware (e.g. auth checks) sees the original headers.
    #[cfg(feature = "http-server")]
    pub(crate) headers: HeaderMap,

    /// JWT claims decoded from the originating request. Never sent over the wire.
    ///
    /// Copied onto each inner [`Request`] in `execute_batch` so that
    /// role/permission guards work correctly for batched HTTP calls.
    ///
    /// Type-erased -- the HTTP engine may insert any [`Claims`]-implementing
    /// type (e.g. neva's `DefaultClaims`, or a custom claims struct).
    #[cfg(feature = "http-server")]
    pub(crate) claims: Option<Arc<dyn Claims>>,

    items: Vec<MessageEnvelope>,
}

impl MessageBatch {
    /// Constructs a new [`MessageBatch`] with a freshly generated correlation ID.
    ///
    /// # Errors
    /// Returns [`crate::error::Error`] if `items` is empty.
    pub fn new(items: Vec<MessageEnvelope>) -> Result<Self, crate::error::Error> {
        if items.is_empty() {
            return Err(crate::error::Error::new(
                crate::error::ErrorCode::InvalidRequest,
                "batch must not be empty",
            ));
        }
        Ok(Self {
            id: RequestId::Uuid(uuid::Uuid::new_v4()),
            session_id: None,
            #[cfg(feature = "http-server")]
            headers: HeaderMap::new(),
            #[cfg(feature = "http-server")]
            claims: None,
            items,
        })
    }

    /// Returns the full correlation key `(session_id/)id`, matching the
    /// pattern used by [`Request`] and [`Notification`].
    pub(crate) fn full_id(&self) -> RequestId {
        let id = self.id.clone();
        if let Some(session_id) = self.session_id {
            id.concat(RequestId::Uuid(session_id))
        } else {
            id
        }
    }

    /// Returns the number of items in the batch.
    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` if the batch has no items.
    ///
    /// Note: a [`MessageBatch`] can never be empty after successful construction,
    /// but this method is provided for API completeness.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Returns an iterator over the batch items.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &MessageEnvelope> {
        self.items.iter()
    }

    /// Returns `true` if the batch contains at least one [`MessageEnvelope::Request`].
    ///
    /// Used by the HTTP transport to decide whether a pending response slot
    /// must be allocated: a notification-only batch produces no response.
    #[inline]
    #[cfg(any(feature = "http-server", feature = "http-client"))]
    pub(crate) fn has_requests(&self) -> bool {
        self.items
            .iter()
            .any(|e| matches!(e, MessageEnvelope::Request(_)))
    }

    /// Returns `true` if the batch contains at least one [`MessageEnvelope::Response`]
    /// that carries an error.
    ///
    /// Used by the HTTP transport alongside [`Self::has_requests`] to decide
    /// whether a pending reply slot must be allocated. Batches with error
    /// responses include synthetic `InvalidRequest` errors that the deserializer
    /// injects for malformed items -- those require an HTTP reply so the caller
    /// receives the per-item error payloads.
    #[inline]
    #[cfg(feature = "http-server")]
    pub(crate) fn has_error_responses(&self) -> bool {
        self.items
            .iter()
            .any(|e| matches!(e, MessageEnvelope::Response(Response::Err(_))))
    }
}

impl IntoIterator for MessageBatch {
    type Item = MessageEnvelope;
    type IntoIter = std::vec::IntoIter<MessageEnvelope>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl Serialize for MessageBatch {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // `id` and `session_id` are internal -- only the items are sent over the wire.
        self.items.serialize(serializer)
    }
}

/// Parameters for an initialization request sent to the server.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitializeRequestParams {
    /// The version of the Model Context Protocol that the client is to use.
    #[serde(rename = "protocolVersion")]
    pub protocol_ver: String,

    /// The client's capabilities.
    pub capabilities: Option<ClientCapabilities>,

    /// Information about the client implementation.
    #[serde(rename = "clientInfo")]
    pub client_info: Option<Implementation>,
}

/// Result of the initialization request sent to the server.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitializeResult {
    /// The version of the Model Context Protocol that the server is to use.
    #[serde(rename = "protocolVersion")]
    pub protocol_ver: String,

    /// The server's capabilities.
    pub capabilities: ServerCapabilities,

    /// Information about the server implementation.
    #[serde(rename = "serverInfo")]
    pub server_info: Implementation,

    /// Optional instructions for using the server and its features.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// Parameters for a `server/discover` request (MCP 2026-07-28).
///
/// Discovery takes no required input; any client metadata rides in the
/// request's `_meta` like every other request.
///
/// # Example
/// ```
/// # #[cfg(not(feature = "legacy-spec"))]
/// # {
/// use neva::types::DiscoverRequestParams;
/// let _p = DiscoverRequestParams::default();
/// # }
/// ```
#[cfg(not(feature = "legacy-spec"))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiscoverRequestParams {}

/// Result of a `server/discover` request (MCP 2026-07-28).
///
/// Structurally mirrors [`InitializeResult`] but is a distinct type so the
/// stateless discovery path is explicit at every call site.
///
/// # Example
/// ```
/// # #[cfg(not(feature = "legacy-spec"))]
/// # {
/// use neva::types::DiscoverResult;
/// let json = r#"{"supportedVersions":["2026-07-28"],"capabilities":{}}"#;
/// let r: DiscoverResult = serde_json::from_str(json).unwrap();
/// assert_eq!(r.supported_versions, ["2026-07-28"]);
/// # }
/// ```
#[cfg(not(feature = "legacy-spec"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoverResult {
    /// The protocol versions this server supports; the client picks one from
    /// the list for subsequent requests.
    ///
    /// Replaces the single `protocolVersion` of earlier drafts: discovery
    /// advertises the whole set so the client can choose, rather than being
    /// told one answer.
    #[serde(rename = "supportedVersions")]
    pub supported_versions: Vec<String>,

    /// The server's capabilities.
    pub capabilities: ServerCapabilities,

    /// Optional instructions for using the server and its features.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,

    /// How long (in milliseconds) the client may cache this result before
    /// re-fetching, analogous to HTTP `Cache-Control: max-age`.
    ///
    /// Mandatory under MCP 2026-07-28, not an optional hint: `0` means treat
    /// the result as immediately stale. neva always emits it; on the way in a
    /// peer that omits it is read as `0` rather than failing the parse.
    #[serde(rename = "ttlMs", default)]
    pub ttl_ms: u64,

    /// Whether this result may be cached across authorization contexts.
    ///
    /// Mandatory under MCP 2026-07-28. Defaults to
    /// [`CacheScope::Private`].
    #[serde(rename = "cacheScope", default)]
    pub cache_scope: crate::types::CacheScope,
}

#[cfg(not(feature = "legacy-spec"))]
impl IntoResponse for DiscoverResult {
    #[inline]
    fn into_response(self, req_id: RequestId) -> Response {
        match serde_json::to_value(self) {
            Ok(v) => Response::success(req_id, v),
            Err(err) => Response::error(req_id, err.into()),
        }
    }
}

/// Describes the name and version of an MCP implementation.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Implementation {
    /// Name of the implementation.
    pub name: String,

    /// Version of the implementation.
    pub version: String,

    /// Optional set of sized icons that the client can display in a user interface.
    ///
    /// Clients that support rendering icons **MUST** support at least the following MIME types:
    /// - `image/png` - PNG images (safe, universal compatibility)
    /// - `image/jpeg` (and `image/jpg`) - JPEG images (safe, universal compatibility)
    ///
    /// Clients that support rendering icons **SHOULD** also support:
    /// - `image/svg+xml` - SVG images (scalable but requires security precautions)
    /// - `image/webp` - WebP images (modern, efficient format)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icons: Option<Vec<Icon>>,
}

/// Represents the type of role in the conversation.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Corresponds to the user in the conversation.
    User,
    /// Corresponds to the AI in the conversation.
    Assistant,
}

/// Represents annotations that can be attached to content.
/// The client can use annotations to inform how objects are used or displayed
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Annotations {
    /// Describes who the intended customer of this object or data is.
    audience: Vec<Role>,

    /// The moment the resource was last modified, as an ISO 8601 formatted string.
    ///
    /// Should be an ISO 8601 formatted string (e.g., **"2025-01-12T15:00:58Z"**).
    ///
    /// **Examples:** last activity timestamp in an open file, timestamp when the resource
    /// was attached, etc.
    #[serde(rename = "lastModified", skip_serializing_if = "Option::is_none")]
    last_modified: Option<DateTime<Utc>>,

    /// Describes how important this data is for operating the server (0 to 1).
    ///
    /// A value of 1 means **most important** and indicates that the data is
    /// effectively required, while 0 means **least important** and indicates that
    /// the data is entirely optional.
    priority: f32,
}

impl Display for Role {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Role::User => write!(f, "user"),
            Role::Assistant => write!(f, "assistant"),
        }
    }
}

impl From<&str> for Role {
    #[inline]
    fn from(role: &str) -> Self {
        match role {
            "user" => Self::User,
            "assistant" => Self::Assistant,
            _ => Self::User,
        }
    }
}

impl From<String> for Role {
    #[inline]
    fn from(role: String) -> Self {
        match role.as_str() {
            "user" => Self::User,
            "assistant" => Self::Assistant,
            _ => Self::User,
        }
    }
}

impl Default for Implementation {
    fn default() -> Self {
        Self {
            name: SDK_NAME.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            icons: None,
        }
    }
}

impl IntoResponse for InitializeResult {
    #[inline]
    fn into_response(self, req_id: RequestId) -> Response {
        match serde_json::to_value(self) {
            Ok(v) => Response::success(req_id, v),
            Err(err) => Response::error(req_id, err.into()),
        }
    }
}

#[cfg(feature = "server")]
impl RequestParams for InitializeRequestParams {}

#[cfg(all(feature = "server", not(feature = "legacy-spec")))]
impl FromHandlerParams for DiscoverRequestParams {
    #[inline]
    fn from_params(_params: &HandlerParams) -> Result<Self, Error> {
        Ok(Self::default())
    }
}

impl From<MessageEnvelope> for Message {
    fn from(envelope: MessageEnvelope) -> Self {
        match envelope {
            MessageEnvelope::Request(r) => Message::Request(r),
            MessageEnvelope::Response(r) => Message::Response(r),
            MessageEnvelope::Notification(n) => Message::Notification(n),
        }
    }
}

impl Message {
    /// Returns whether the message is a [`Request`]
    #[inline]
    pub fn is_request(&self) -> bool {
        matches!(self, Message::Request(_))
    }

    /// Returns whether the message is a [`Response`]
    #[inline]
    pub fn is_response(&self) -> bool {
        matches!(self, Message::Response(_))
    }

    /// Returns whether the message is a [`Notification`]
    #[inline]
    pub fn is_notification(&self) -> bool {
        matches!(self, Message::Notification(_))
    }

    /// Returns `true` if this message is a [`MessageBatch`]
    #[inline]
    pub fn is_batch(&self) -> bool {
        matches!(self, Message::Batch(_))
    }

    /// Returns [`Message`] ID
    #[inline]
    pub fn id(&self) -> RequestId {
        match self {
            Message::Request(req) => req.id(),
            Message::Response(resp) => resp.id().clone(),
            Message::Notification(_) | Message::Batch(_) => RequestId::default(),
        }
    }

    /// Returns the full id (session_id?/message_id)
    pub fn full_id(&self) -> RequestId {
        match self {
            Message::Request(req) => req.full_id(),
            Message::Response(resp) => resp.full_id(),
            Message::Notification(notification) => notification.full_id(),
            Message::Batch(batch) => batch.full_id(),
        }
    }

    /// Returns MCP Session ID
    #[inline]
    pub fn session_id(&self) -> Option<&uuid::Uuid> {
        match self {
            Message::Request(req) => req.session_id.as_ref(),
            Message::Response(resp) => resp.session_id(),
            Message::Notification(notification) => notification.session_id.as_ref(),
            Message::Batch(batch) => batch.session_id.as_ref(),
        }
    }

    /// Sets MCP Session ID
    pub fn set_session_id(mut self, id: uuid::Uuid) -> Self {
        match self {
            Message::Request(ref mut req) => req.session_id = Some(id),
            Message::Notification(ref mut notification) => notification.session_id = Some(id),
            Message::Response(resp) => self = Message::Response(resp.set_session_id(id)),
            Message::Batch(ref mut batch) => batch.session_id = Some(id),
        }
        self
    }

    /// Sets HTTP headers for [`Request`], [`Response`], or [`MessageBatch`] message
    #[cfg(feature = "http-server")]
    pub fn set_headers(mut self, headers: HeaderMap) -> Self {
        match self {
            Message::Request(ref mut req) => req.headers = headers,
            Message::Response(resp) => self = Message::Response(resp.set_headers(headers)),
            Message::Batch(ref mut batch) => batch.headers = headers,
            _ => (),
        }
        self
    }

    /// Sets Authentication and Authorization claims for [`Request`] or [`MessageBatch`] message.
    ///
    /// Accepts an [`Arc`]-wrapped trait object so any HTTP engine can
    /// attach its own [`Claims`]-implementing type -- neva does not
    /// require the concrete type, only that it can supply roles and
    /// permissions for the per-tool/prompt/resource gate.
    #[cfg(feature = "http-server")]
    pub(crate) fn set_claims(mut self, claims: Arc<dyn Claims>) -> Self {
        match self {
            Message::Request(ref mut req) => req.claims = Some(claims),
            Message::Batch(ref mut batch) => batch.claims = Some(claims),
            _ => (),
        }
        self
    }
}

impl Annotations {
    /// Parses annotations from a JSON string.
    ///
    /// # Panics
    /// if `json` is not valid JSON or does not describe annotations.
    #[inline]
    pub fn from_json_str(json: &str) -> Self {
        serde_json::from_str(json).expect("Annotations: Incorrect JSON string provided")
    }

    /// Adds `role` to the intended audience of the object, after the roles already added.
    ///
    /// # Example
    /// ```
    /// use neva::types::{Annotations, Role};
    ///
    /// let annotations = Annotations::default()
    ///     .with_audience(Role::User)
    ///     .with_audience(Role::Assistant);
    /// let json = serde_json::to_value(&annotations).unwrap();
    /// assert_eq!(json["audience"], serde_json::json!(["user", "assistant"]));
    /// ```
    pub fn with_audience<T: Into<Role>>(mut self, role: T) -> Self {
        self.audience.push(role.into());
        self
    }

    /// Sets how important the object is, from `0.0` (entirely optional) to `1.0`
    /// (effectively required).
    ///
    /// Default: `0.0`.
    ///
    /// # Example
    /// ```
    /// use neva::types::Annotations;
    ///
    /// let annotations = Annotations::default().with_priority(0.9);
    /// let json = serde_json::to_value(&annotations).unwrap();
    /// assert_eq!(json["priority"].as_f64().map(|p| p as f32), Some(0.9));
    /// ```
    pub fn with_priority(mut self, priority: f32) -> Self {
        self.priority = priority;
        self
    }

    /// Sets the moment the object was last modified.
    ///
    /// # Example
    /// ```
    /// use neva::types::Annotations;
    /// use chrono::Utc;
    ///
    /// let annotations = Annotations::default().with_last_modified(Utc::now());
    /// let json = serde_json::to_value(&annotations).unwrap();
    /// assert!(json["lastModified"].is_string());
    /// ```
    pub fn with_last_modified(mut self, last_modified: DateTime<Utc>) -> Self {
        self.last_modified = Some(last_modified);
        self
    }
}

impl Implementation {
    /// Sets the icons a client may show for the implementation, replacing any set before.
    ///
    /// # Example
    /// ```
    /// use neva::types::{Icon, Implementation};
    ///
    /// let info = Implementation::default()
    ///     .with_icons([Icon::new("https://example.com/logo.png")]);
    /// assert_eq!(info.icons.map(|icons| icons.len()), Some(1));
    /// ```
    #[inline]
    pub fn with_icons(mut self, icons: impl IntoIterator<Item = Icon>) -> Self {
        self.icons = Some(icons.into_iter().collect());
        self
    }
}

#[cfg(all(feature = "server", feature = "legacy-spec"))]
impl InitializeResult {
    pub(crate) fn new(options: &McpOptions) -> Self {
        Self {
            protocol_ver: options.protocol_ver().into(),
            capabilities: ServerCapabilities {
                tools: options.tools_capability(),
                resources: options.resources_capability(),
                prompts: options.prompts_capability(),
                // The `logging/setLevel` handler is only registered under the
                // `tracing` feature; advertise the capability only when the
                // handler exists, otherwise clients that trust capabilities
                // (e.g. MCP Inspector) call it and hit `MethodNotFound`.
                #[cfg(all(feature = "legacy-spec", feature = "tracing"))]
                logging: Some(LoggingCapability::default()),
                #[cfg(all(feature = "legacy-spec", not(feature = "tracing")))]
                logging: None,
                completions: Some(CompletionsCapability::default()),
                #[cfg(feature = "tasks")]
                tasks: options.tasks_capability(),
                experimental: None,
            },
            server_info: options.implementation.clone(),
            instructions: options.instructions().map(Into::into),
        }
    }
}

#[cfg(all(feature = "server", not(feature = "legacy-spec")))]
impl DiscoverResult {
    pub(crate) fn new(options: &McpOptions) -> Self {
        Self {
            supported_versions: vec![options.protocol_ver().into()],
            capabilities: ServerCapabilities {
                tools: options.tools_capability(),
                resources: options.resources_capability(),
                prompts: options.prompts_capability(),
                completions: Some(CompletionsCapability::default()),
                extensions: options.extensions(),
                // The legacy field exists in this build only because the
                // dual-mode client resurrects it; the 2026-07-28 server always
                // advertises tasks through `extensions`.
                #[cfg(all(feature = "tasks", feature = "client"))]
                tasks: None,
                experimental: None,
            },
            instructions: options.instructions().map(Into::into),
            ttl_ms: cache::DEFAULT_TTL_MS,
            cache_scope: CacheScope::Private,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(feature = "legacy-spec"))]
    #[test]
    fn discover_result_roundtrips() {
        // Discovery advertises the *set* of supported versions and no longer
        // carries `serverInfo` -- servers identify themselves in each result's
        // `_meta` instead.
        let json = r#"{"supportedVersions":["2026-07-28"],"capabilities":{}}"#;
        let parsed: DiscoverResult = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.supported_versions, ["2026-07-28"]);
        let back = serde_json::to_value(&parsed).unwrap();
        assert_eq!(back["supportedVersions"], serde_json::json!(["2026-07-28"]));
        assert!(back.get("serverInfo").is_none());
        assert!(back.get("protocolVersion").is_none());
    }

    #[cfg(all(feature = "server", not(feature = "legacy-spec")))]
    #[test]
    fn discover_advertises_push_capabilities_backed_by_subscriptions() {
        // `subscriptions/listen` is how MCP 2026-07-28 delivers these, so a
        // configured `listChanged` / `subscribe` is a promise the server can
        // keep and must advertise -- clients narrow their listen filter against
        // exactly this.
        let options = McpOptions::default()
            .with_tools(|t| t.with_list_changed())
            .with_resources(|r| r.with_subscribe().with_list_changed())
            .with_prompts(|p| p.with_list_changed());

        let discover = DiscoverResult::new(&options);
        let caps = serde_json::to_value(&discover.capabilities).unwrap();

        assert_eq!(caps["tools"]["listChanged"], serde_json::json!(true));
        assert_eq!(caps["resources"]["subscribe"], serde_json::json!(true));
        assert_eq!(caps["resources"]["listChanged"], serde_json::json!(true));
        assert_eq!(caps["prompts"]["listChanged"], serde_json::json!(true));
    }

    #[cfg(all(feature = "server", not(feature = "legacy-spec")))]
    #[test]
    fn discover_carries_instructions_only_when_set() {
        let unset = serde_json::to_value(DiscoverResult::new(&McpOptions::default())).unwrap();
        assert!(unset.get("instructions").is_none(), "got: {unset}");

        let options = McpOptions::default().with_instructions("Recall before answering.");
        let set = serde_json::to_value(DiscoverResult::new(&options)).unwrap();
        assert_eq!(set["instructions"], "Recall before answering.");
    }

    #[cfg(all(feature = "server", feature = "legacy-spec"))]
    #[test]
    fn initialize_carries_instructions_only_when_set() {
        let unset = serde_json::to_value(InitializeResult::new(&McpOptions::default())).unwrap();
        assert!(unset.get("instructions").is_none(), "got: {unset}");

        let options = McpOptions::default().with_instructions("Recall before answering.");
        let set = serde_json::to_value(InitializeResult::new(&options)).unwrap();
        assert_eq!(set["instructions"], "Recall before answering.");
    }

    /// The `logging` capability must be advertised iff the `logging/setLevel`
    /// handler is compiled in (the `tracing` feature). Advertising it without
    /// the handler sends capability-trusting clients into `MethodNotFound`
    /// (caught live by MCP Inspector against `examples/server`).
    #[cfg(all(feature = "server", feature = "legacy-spec"))]
    #[test]
    fn logging_capability_is_advertised_iff_handler_compiled() {
        let init = InitializeResult::new(&McpOptions::default());
        let caps = serde_json::to_value(&init.capabilities).unwrap();
        #[cfg(feature = "tracing")]
        assert!(caps.get("logging").is_some());
        #[cfg(not(feature = "tracing"))]
        assert!(caps.get("logging").is_none());
    }

    #[test]
    fn message_envelope_deserializes_request() {
        let json = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":null}"#;
        let envelope: MessageEnvelope = serde_json::from_str(json).unwrap();
        assert!(matches!(envelope, MessageEnvelope::Request(_)));
    }

    #[test]
    fn message_batch_rejects_empty_vec() {
        let err = MessageBatch::new(vec![]);
        assert!(err.is_err());
    }

    #[test]
    fn message_batch_rejects_empty_json_array() {
        let err: Result<MessageBatch, _> = serde_json::from_str("[]");
        assert!(err.is_err());
    }

    #[test]
    fn message_batch_accepts_non_empty() {
        let json = r#"[{"jsonrpc":"2.0","id":1,"method":"ping","params":null}]"#;
        let batch: MessageBatch = serde_json::from_str(json).unwrap();
        assert_eq!(batch.len(), 1);
    }

    #[test]
    fn message_deserializes_batch() {
        let json = r#"[{"jsonrpc":"2.0","id":1,"method":"ping","params":null}]"#;
        let msg: Message = serde_json::from_str(json).unwrap();
        assert!(matches!(msg, Message::Batch(_)));
    }

    #[test]
    fn message_batch_emits_null_error_for_malformed_item_without_id() {
        // A malformed item with no "id" yields an Invalid Request response with
        // a null id (JSON-RPC 2.0 section 5.1).
        let json = r#"[
            {"jsonrpc":"2.0","id":1,"method":"ping","params":null},
            {"not":"valid json-rpc"}
        ]"#;
        let batch: MessageBatch = serde_json::from_str(json).unwrap();
        assert_eq!(batch.len(), 2);
        let mut iter = batch.iter();
        assert!(matches!(iter.next(), Some(MessageEnvelope::Request(_))));
        let second = iter.next().expect("second item should be present");
        let MessageEnvelope::Response(resp) = second else {
            panic!("expected error response for malformed item, got {second:?}");
        };
        assert!(matches!(resp, Response::Err(_)));
        // The id must serialize as JSON null.
        let serialized = serde_json::to_string(resp).unwrap();
        assert!(
            serialized.contains(r#""id":null"#),
            "expected null id, got: {serialized}"
        );
    }

    #[test]
    fn message_batch_produces_error_response_for_malformed_item_with_id() {
        // A malformed item that carries an "id" yields an Invalid Request response
        // with that id preserved.
        let json = r#"[
            {"jsonrpc":"2.0","id":1,"method":"ping","params":null},
            {"jsonrpc":"2.0","id":2,"params":"not-an-object-and-no-method"}
        ]"#;
        let batch: MessageBatch = serde_json::from_str(json).unwrap();
        assert_eq!(batch.len(), 2);
        let mut iter = batch.iter();
        assert!(matches!(iter.next(), Some(MessageEnvelope::Request(_))));
        let second = iter.next().expect("second item should be present");
        let MessageEnvelope::Response(resp) = second else {
            panic!("expected error response for malformed item, got {second:?}");
        };
        assert!(matches!(resp, Response::Err(_)));
        let serialized = serde_json::to_string(resp).unwrap();
        assert!(
            serialized.contains(r#""id":2"#),
            "expected id 2, got: {serialized}"
        );
    }

    #[test]
    fn message_batch_all_malformed_without_ids_produces_null_error_responses() {
        // Even when every item is malformed with no id, the batch deserializes
        // successfully and produces null-id Invalid Request error responses --
        // one per item.
        let json = r#"[{"not":"valid"},{"also":"not valid"}]"#;
        let batch: MessageBatch = serde_json::from_str(json).unwrap();
        assert_eq!(batch.len(), 2);
        for envelope in batch.iter() {
            let MessageEnvelope::Response(resp) = envelope else {
                panic!("expected error response, got {envelope:?}");
            };
            assert!(matches!(resp, Response::Err(_)));
            let serialized = serde_json::to_string(resp).unwrap();
            assert!(
                serialized.contains(r#""id":null"#),
                "expected null id, got: {serialized}"
            );
        }
    }
}
