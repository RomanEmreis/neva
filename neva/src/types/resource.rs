//! Represents an MCP resource

#[cfg(feature = "server")]
use crate::app::{context::Context, handler::RequestParams};
use crate::types::request::RequestParamsMeta;
use crate::types::{Annotations, Cursor, Icon};
#[cfg(feature = "server")]
use crate::types::{IntoResponse, Page, RequestId, Response};
use serde::{Deserialize, Serialize};

pub use read_resource_result::{
    BlobResourceContents, EmptyResourceContents, JsonResourceContents, ReadResourceResult,
    ResourceContents, TextResourceContents,
};
#[cfg(feature = "server")]
pub use template::ReadResourceHandler;
pub use template::{
    ListResourceTemplatesRequestParams, ListResourceTemplatesResult, ResourceTemplate,
};
pub use uri::Uri;

#[cfg(all(feature = "server", feature = "di"))]
pub(crate) use from_request::{Payload, ResourceArgument, Source};

#[cfg(feature = "server")]
pub(crate) use route::Route;

#[cfg(feature = "server")]
mod from_request;
mod read_resource_result;
#[cfg(feature = "server")]
pub(crate) mod route;
pub(crate) mod template;
mod uri;

/// The JSON-RPC method names of resources.
pub mod commands {
    /// Command name that returns a list of resources available on MCP server
    pub const LIST: &str = "resources/list";

    /// Notification name that indicates that the list of resources has changed.
    pub const LIST_CHANGED: &str = "notifications/resources/list_changed";

    /// Command name that returns a list of resource templates available on MCP server.
    pub const TEMPLATES_LIST: &str = "resources/templates/list";

    /// Command name that returns the resource data
    pub const READ: &str = "resources/read";

    /// Command name that subscribes to resource updates.
    ///
    /// Legacy only. MCP 2026-07-28 does not delete per-resource subscriptions,
    /// it folds them into the `subscriptions/listen` filter: a subscription is
    /// a URI in `SubscriptionFilter::resource_subscriptions`, scoped to that
    /// stream rather than to server-side state. The constant stays compiled in
    /// a 2026-07-28 *client* build because the dual-mode fallback still speaks
    /// to legacy peers.
    #[cfg(any(feature = "legacy-spec", feature = "client"))]
    pub const SUBSCRIBE: &str = "resources/subscribe";

    /// Command name that unsubscribes from resource updates.
    ///
    /// Legacy only; see [`SUBSCRIBE`]. Under MCP 2026-07-28 a subscription ends
    /// with the stream that carries it.
    #[cfg(any(feature = "legacy-spec", feature = "client"))]
    pub const UNSUBSCRIBE: &str = "resources/unsubscribe";

    /// Notification name that indicates that the resource has been updated.
    pub const UPDATED: &str = "notifications/resources/updated";
}

/// Represents a known resource that the server is capable of reading.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resource {
    /// The URI of this resource.
    pub uri: Uri,

    /// A human-readable name for this resource.
    pub name: String,

    /// A description of what this resource represents.
    #[serde(rename = "description", skip_serializing_if = "Option::is_none")]
    pub descr: Option<String>,

    /// The MIME type of this resource, if known.
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,

    /// The resource size in bytes, if known
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<usize>,

    /// Intended for UI and end-user contexts - optimized to be human-readable and easily understood,
    /// even by those unfamiliar with domain-specific terminology.
    ///
    /// If not provided, the name should be used for display (except for Tool,
    /// where `annotations.title` should be given precedence over using `name`, if present).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// Optional annotations for the client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,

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

    /// Metadata reserved by MCP for protocol-level metadata.
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

/// Sent from the client to request a list of resources the server has.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ListResourcesRequestParams {
    /// An opaque token representing the current pagination position.
    /// If provided, the server should return results starting after this cursor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Cursor>,
}

/// Sent from the client to the server to read a specific resource URI.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Serialize, Deserialize)]
pub struct ReadResourceRequestParams {
    /// The URI of the resource to read. The URI can use any protocol;
    /// it is up to the server how to interpret it.
    pub uri: Uri,

    /// Metadata related to the request that provides additional protocol-level information.
    ///
    /// > **Note:** This can include progress tracking tokens and other protocol-specific properties
    /// > that are not part of the primary request parameters.
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<RequestParamsMeta>,

    /// Path arguments extracted from [`Uri`]
    #[serde(skip)]
    #[cfg(feature = "server")]
    pub(crate) args: Option<Box<[String]>>,
}

/// The server's response to a resources/list request from the client.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/2024-11-05/schema.json) for details
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ListResourcesResult {
    /// A list of resources that the server offers.
    pub resources: Vec<Resource>,

    /// An opaque token representing the pagination position after the last returned result.
    ///
    /// When a paginated result has more data available, the `next_cursor`
    /// field will contain `Some` token that can be used in subsequent requests
    /// to fetch the next page. When there are no more results to return, the `next_cursor` field
    /// will be `None`.
    #[serde(rename = "nextCursor", skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<Cursor>,

    /// How long (in milliseconds) the client may cache this result before
    /// re-fetching, analogous to HTTP `Cache-Control: max-age`.
    ///
    /// Mandatory under MCP 2026-07-28, not an optional hint: `0` means treat
    /// the result as immediately stale. neva always emits it; on the way in a
    /// peer that omits it is read as `0` rather than failing the parse.
    #[cfg(not(feature = "legacy-spec"))]
    #[serde(rename = "ttlMs", default)]
    pub ttl_ms: u64,

    /// Whether this result may be cached across authorization contexts.
    ///
    /// Mandatory under MCP 2026-07-28. Defaults to
    /// [`CacheScope::Private`](crate::types::cache::CacheScope::Private).
    #[cfg(not(feature = "legacy-spec"))]
    #[serde(rename = "cacheScope", default)]
    pub cache_scope: crate::types::CacheScope,
}

/// Sent from the client to request resources/updated notifications
/// from the server whenever a particular resource changes.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Serialize, Deserialize)]
pub struct SubscribeRequestParams {
    /// The URI of the resource to subscribe to.
    /// The URI can use any protocol; it is up to the server how to interpret it.
    pub uri: Uri,
}

/// Sent from the client to request not receiving updated notifications
/// from the server whenever a primitive resource changes.
///
/// Legacy only; see [`commands::UNSUBSCRIBE`].
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[cfg(any(feature = "legacy-spec", feature = "client"))]
#[derive(Debug, Serialize, Deserialize)]
pub struct UnsubscribeRequestParams {
    /// The URI of the resource to unsubscribe from.
    /// The URI can use any protocol; it is up to the server how to interpret it.
    pub uri: Uri,
}

impl<T: Into<Uri>> From<T> for SubscribeRequestParams {
    #[inline]
    fn from(uri: T) -> Self {
        Self { uri: uri.into() }
    }
}

#[cfg(any(feature = "legacy-spec", feature = "client"))]
impl<T: Into<Uri>> From<T> for UnsubscribeRequestParams {
    #[inline]
    fn from(uri: T) -> Self {
        Self { uri: uri.into() }
    }
}

#[cfg(feature = "server")]
impl IntoResponse for ListResourcesResult {
    #[inline]
    fn into_response(self, req_id: RequestId) -> Response {
        match serde_json::to_value(self) {
            Ok(v) => Response::success(req_id, v),
            Err(err) => Response::error(req_id, err.into()),
        }
    }
}

#[cfg(feature = "server")]
impl<const N: usize> From<[Resource; N]> for ListResourcesResult {
    #[inline]
    #[cfg_attr(feature = "legacy-spec", allow(clippy::needless_update))]
    fn from(resources: [Resource; N]) -> Self {
        Self {
            next_cursor: None,
            resources: resources.to_vec(),
            ..Default::default()
        }
    }
}

#[cfg(feature = "server")]
impl From<Vec<Resource>> for ListResourcesResult {
    #[inline]
    #[cfg_attr(feature = "legacy-spec", allow(clippy::needless_update))]
    fn from(resources: Vec<Resource>) -> Self {
        Self {
            next_cursor: None,
            resources,
            ..Default::default()
        }
    }
}

#[cfg(feature = "server")]
impl From<Page<'_, Resource>> for ListResourcesResult {
    #[inline]
    #[cfg_attr(feature = "legacy-spec", allow(clippy::needless_update))]
    fn from(page: Page<'_, Resource>) -> Self {
        Self {
            next_cursor: page.next_cursor,
            resources: page.items.to_vec(),
            ..Default::default()
        }
    }
}

#[cfg(feature = "server")]
impl RequestParams for ListResourcesRequestParams {}

#[cfg(feature = "server")]
impl RequestParams for ReadResourceRequestParams {}

#[cfg(feature = "server")]
impl RequestParams for SubscribeRequestParams {}

#[cfg(all(feature = "server", any(feature = "legacy-spec", feature = "client")))]
impl RequestParams for UnsubscribeRequestParams {}

#[cfg(feature = "server")]
impl ListResourcesResult {
    /// Creates an empty list of resources with no next page.
    #[inline]
    pub fn new() -> Self {
        Default::default()
    }
}

impl From<Uri> for Resource {
    #[inline]
    fn from(uri: Uri) -> Self {
        Self {
            name: uri.to_string(),
            title: None,
            descr: None,
            mime: None,
            size: None,
            annotations: None,
            meta: None,
            icons: None,
            uri,
        }
    }
}

impl From<String> for Resource {
    #[inline]
    fn from(uri: String) -> Self {
        Self {
            name: uri.clone(),
            title: None,
            uri: uri.into(),
            descr: None,
            mime: None,
            size: None,
            annotations: None,
            icons: None,
            meta: None,
        }
    }
}

impl From<Uri> for ReadResourceRequestParams {
    #[inline]
    fn from(uri: Uri) -> Self {
        Self {
            meta: None,
            #[cfg(feature = "server")]
            args: None,
            uri,
        }
    }
}

#[cfg(feature = "server")]
impl ReadResourceRequestParams {
    /// Includes [`Context`] into request metadata. If metadata is `None` it creates a new.
    pub(crate) fn with_context(mut self, ctx: Context) -> Self {
        self.meta.get_or_insert_default().context = Some(ctx);
        self
    }

    /// Includes path arguments extracted from [`Uri`]
    #[cfg(feature = "server")]
    pub(crate) fn with_args(mut self, args: Box<[String]>) -> Self {
        self.args = Some(args);
        self
    }
}

#[cfg(feature = "server")]
impl Resource {
    /// Creates a resource at `uri` named `name`, with nothing else set.
    ///
    /// # Example
    /// ```
    /// use neva::types::Resource;
    ///
    /// let resource = Resource::new("file:///readme.md", "readme");
    /// assert_eq!(resource.name, "readme");
    /// ```
    #[inline]
    pub fn new<U: Into<Uri>, S: Into<String>>(uri: U, name: S) -> Self {
        Self {
            uri: uri.into(),
            name: name.into(),
            title: None,
            descr: None,
            mime: None,
            size: None,
            annotations: None,
            icons: None,
            meta: None,
        }
    }

    /// Sets the resource's name, its identifier for a program.
    ///
    /// # Example
    /// ```
    /// use neva::types::Resource;
    ///
    /// let resource = Resource::new("file:///readme.md", "readme").with_name("README");
    /// assert_eq!(resource.name, "README");
    /// ```
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets a description of the resource, which a model may read.
    ///
    /// # Example
    /// ```
    /// use neva::types::Resource;
    ///
    /// let resource = Resource::new("file:///readme.md", "readme")
    ///     .with_descr("How to build and run the project.");
    /// assert!(resource.descr.is_some());
    /// ```
    pub fn with_descr(mut self, description: impl Into<String>) -> Self {
        self.descr = Some(description.into());
        self
    }

    /// Sets the MIME type of the resource's contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::Resource;
    ///
    /// let resource = Resource::new("file:///readme.md", "readme").with_mime("text/markdown");
    /// assert_eq!(resource.mime.as_deref(), Some("text/markdown"));
    /// ```
    pub fn with_mime(mut self, mime: impl Into<String>) -> Self {
        self.mime = Some(mime.into());
        self
    }

    /// Sets the size of the resource's contents in bytes, which a client may show or use to
    /// estimate its context window use.
    ///
    /// # Example
    /// ```
    /// use neva::types::Resource;
    ///
    /// let resource = Resource::new("file:///readme.md", "readme").with_size(2048);
    /// assert_eq!(resource.size, Some(2048));
    /// ```
    pub fn with_size(mut self, size: usize) -> Self {
        self.size = Some(size);
        self
    }

    /// Sets the annotations that tell the client how to use or show the resource, configured
    /// by `config`.
    ///
    /// `config` takes empty annotations and returns them changed.
    ///
    /// # Example
    /// ```
    /// use neva::types::{Resource, Role};
    ///
    /// let resource = Resource::new("file:///readme.md", "readme")
    ///     .with_annotations(|a| a.with_audience(Role::User).with_priority(0.8));
    /// assert!(resource.annotations.is_some());
    /// ```
    pub fn with_annotations<F>(mut self, config: F) -> Self
    where
        F: FnOnce(Annotations) -> Annotations,
    {
        self.annotations = Some(config(Default::default()));
        self
    }

    /// Sets a human-readable title, which a client shows in place of the name.
    ///
    /// # Example
    /// ```
    /// use neva::types::Resource;
    ///
    /// let resource = Resource::new("file:///readme.md", "readme").with_title("Project README");
    /// assert_eq!(resource.title.as_deref(), Some("Project README"));
    /// ```
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the icons a client may show for the resource, replacing any set before.
    ///
    /// # Example
    /// ```
    /// use neva::types::{Icon, Resource};
    ///
    /// let mut resource = Resource::new("file:///readme.md", "readme");
    /// resource.with_icons([Icon::new("https://example.com/doc.png")]);
    /// assert_eq!(resource.icons.map(|icons| icons.len()), Some(1));
    /// ```
    pub fn with_icons(&mut self, icons: impl IntoIterator<Item = Icon>) -> &mut Self {
        self.icons = Some(icons.into_iter().collect());
        self
    }

    /// Sets the MCP Apps metadata carried on this resource's `resources/list`
    /// entry.
    ///
    /// The listing-level block is a static default a host can review at
    /// connection time. When the `resources/read` content item carries one too,
    /// the content item wins -- see
    /// [`ResourceContents::with_ui`](crate::types::ResourceContents::with_ui).
    ///
    /// Merges into `_meta` rather than replacing it.
    ///
    /// # Examples
    /// ```
    /// use neva::types::{Resource, UiCsp, UiResourceMeta};
    ///
    /// let resource = Resource::new("ui://weather/dashboard", "dashboard")
    ///     .with_mime(neva::types::APP_MIME_TYPE)
    ///     .with_ui(UiResourceMeta::new()
    ///         .with_csp(UiCsp::new().with_connect_domains(["https://api.example.com"])));
    ///
    /// assert!(resource.ui().is_some());
    /// ```
    #[cfg(feature = "apps")]
    pub fn with_ui(mut self, ui: crate::types::UiResourceMeta) -> Self {
        crate::types::apps::set_ui_meta(&mut self.meta, &ui);
        self
    }
}

/// MCP Apps: reading the `_meta.ui` block off a `resources/list` entry.
#[cfg(feature = "apps")]
impl Resource {
    /// The resource's MCP Apps metadata, or `None` when it has none or when the
    /// block does not parse.
    ///
    /// # Examples
    /// ```
    /// # #[cfg(feature = "server")] {
    /// use neva::types::Resource;
    ///
    /// assert!(Resource::new("res://plain", "plain").ui().is_none());
    /// # }
    /// ```
    #[inline]
    pub fn ui(&self) -> Option<crate::types::UiResourceMeta> {
        crate::types::apps::get_ui_meta(self.meta.as_ref())
    }
}

#[cfg(test)]
mod tests {}
