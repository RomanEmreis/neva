//! Utilities for Resource templates

#[cfg(feature = "server")]
use crate::app::handler::{Handler, HandlerFn, HandlerParams, RequestParams};
#[cfg(feature = "server")]
use crate::error::Error;
#[cfg(feature = "server")]
use crate::shared::BoxFuture;
#[cfg(feature = "server")]
use crate::shared::{BlockingFn, marker};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Debug;
#[cfg(feature = "server")]
use std::{future::Future, sync::Arc};

use crate::types::{
    Annotations, Cursor, Icon, IntoResponse, Page, RequestId, Response, resource::Uri,
};

#[cfg(feature = "server")]
use crate::types::{ReadResourceRequestParams, ReadResourceResult};

/// Represents a known resource template that the server is capable of reading.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Clone, Serialize, Deserialize)]
pub struct ResourceTemplate {
    /// The URI template that identifies this resource template.
    #[serde(rename = "uriTemplate")]
    pub uri_template: Uri,

    /// A human-readable name for this resource template.
    pub name: String,

    /// Intended for UI and end-user contexts -- optimized to be human-readable and easily understood,
    /// even by those unfamiliar with domain-specific terminology.
    ///
    /// If not provided, the name should be used for display (except for Tool,
    /// where `annotations.title` should be given precedence over using `name`, if present).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// A description of what this resource template represents.
    pub descr: Option<String>,

    /// The MIME type of this resource template, if known.
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,

    /// Optional annotations for the resource template.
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
    pub meta: Option<Value>,

    /// What a caller must hold to read the resource.
    #[serde(skip)]
    #[cfg(feature = "http-server")]
    pub(crate) required: crate::transport::http::core::auth::RequiredClaims,
}

/// Sent from the client to request a list of resource templates the server has.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ListResourceTemplatesRequestParams {
    /// An opaque token representing the current pagination position.
    /// If provided, the server should return results starting after this cursor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Cursor>,
}

/// The server's response to a resources/templates/list request from the client.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ListResourceTemplatesResult {
    /// A list of resource templates that the server offers.
    #[serde(rename = "resourceTemplates")]
    pub templates: Vec<ResourceTemplate>,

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

impl IntoResponse for ListResourceTemplatesResult {
    #[inline]
    fn into_response(self, req_id: RequestId) -> Response {
        match serde_json::to_value(self) {
            Ok(v) => Response::success(req_id, v),
            Err(err) => Response::error(req_id, err.into()),
        }
    }
}

impl From<Vec<ResourceTemplate>> for ListResourceTemplatesResult {
    #[inline]
    #[cfg_attr(feature = "legacy-spec", allow(clippy::needless_update))]
    fn from(templates: Vec<ResourceTemplate>) -> Self {
        Self {
            next_cursor: None,
            templates,
            ..Default::default()
        }
    }
}

impl From<Page<'_, ResourceTemplate>> for ListResourceTemplatesResult {
    #[inline]
    #[cfg_attr(feature = "legacy-spec", allow(clippy::needless_update))]
    fn from(page: Page<'_, ResourceTemplate>) -> Self {
        Self {
            next_cursor: page.next_cursor,
            templates: page.items.to_vec(),
            ..Default::default()
        }
    }
}

#[cfg(feature = "server")]
impl RequestParams for ListResourceTemplatesRequestParams {}

impl ListResourceTemplatesResult {
    /// Creates an empty list of resource templates with no next page.
    #[inline]
    pub fn new() -> Self {
        Default::default()
    }
}

/// Describes a generic resource read handler.
///
/// Named for the request it answers (`resources/read`), which also keeps it
/// apart from the crate-internal `route::ResourceHandler` that stores one.
///
/// Implemented for every function whose parameters are extractable from a
/// [`ReadResourceRequestParams`] and whose return type converts into a
/// [`ReadResourceResult`], in both shapes a handler can take: an
/// **asynchronous** one returning a future of such a value
/// ([`marker::Async`], the default) and a **synchronous** one returning the
/// value itself ([`marker::Immediate`]).
///
/// `M` records which of the two a given function is and is inferred at the
/// registration site. See [`crate::types::ToolHandler`] for the same
/// distinction on tools.
#[cfg(feature = "server")]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a valid resource handler",
    label = "not a resource handler",
    note = "a resource handler is a function of extractable arguments returning either a value \
            that converts into `ReadResourceResult` or a future of one",
    note = "check that every parameter can be extracted from the read request and that the \
            return type implements `TryInto<ReadResourceResult>`"
)]
pub trait ReadResourceHandler<Args, M = marker::Async>: HandlerFn<Args, M> {}

macro_rules! impl_generic_resource_handler ({ $($param:ident)* } => {
    #[cfg(feature = "server")]
    impl<Func, Fut: Send, $($param,)*> ReadResourceHandler<($($param,)*), marker::Async> for Func
    where
        Func: Fn($($param),*) -> Fut + Send + Sync + Clone + 'static,
        Fut: Future + 'static,
    {}
    // The synchronous shape. `R: TryInto<ReadResourceResult>` is what keeps
    // this impl and the asynchronous one apart during selection -- see
    // `HandlerFn` -- so it must stay here rather than move to the
    // registration methods.
    #[cfg(feature = "server")]
    impl<Func, R, $($param,)*> ReadResourceHandler<($($param,)*), marker::Immediate> for Func
    where
        Func: Fn($($param),*) -> R + Send + Sync + Clone + 'static,
        R: TryInto<ReadResourceResult> + Send + 'static,
    {}
    // The same handler moved onto the blocking pool by `neva::blocking`.
    #[cfg(feature = "server")]
    impl<Func, R, $($param: Send + 'static,)*> ReadResourceHandler<($($param,)*), marker::Immediate> for BlockingFn<Func>
    where
        Func: Fn($($param),*) -> R + Send + Sync + Clone + 'static,
        R: TryInto<ReadResourceResult> + Send + 'static,
    {}
});

impl_generic_resource_handler! {}
impl_generic_resource_handler! { T1 }
impl_generic_resource_handler! { T1 T2 }
impl_generic_resource_handler! { T1 T2 T3 }
impl_generic_resource_handler! { T1 T2 T3 T4 }
impl_generic_resource_handler! { T1 T2 T3 T4 T5 }

/// Represents a function that reads a resource
#[cfg(feature = "server")]
pub(crate) struct ResourceFunc<F, R, Args, M>
where
    F: ReadResourceHandler<Args, M, Output = R>,
    R: TryInto<ReadResourceResult>,
    Args: TryFrom<ReadResourceRequestParams, Error = Error>,
{
    func: F,
    // See `ToolFunc`: a function pointer keeps the phantom marker from
    // dragging auto traits onto the `Arc`-ed handler.
    _marker: std::marker::PhantomData<fn() -> (Args, M)>,
}

#[cfg(feature = "server")]
impl<F, R, Args, M> ResourceFunc<F, R, Args, M>
where
    F: ReadResourceHandler<Args, M, Output = R>,
    R: TryInto<ReadResourceResult>,
    Args: TryFrom<ReadResourceRequestParams, Error = Error>,
{
    /// Creates a new [`ResourceFunc`] wrapped into [`Arc`]
    pub(crate) fn new(func: F) -> Arc<Self> {
        let func = Self {
            func,
            _marker: std::marker::PhantomData,
        };
        Arc::new(func)
    }
}

#[cfg(feature = "server")]
impl<F, R, Args, M> Handler<ReadResourceResult> for ResourceFunc<F, R, Args, M>
where
    F: ReadResourceHandler<Args, M, Output = R>,
    R: TryInto<ReadResourceResult>,
    R::Error: Into<Error>,
    Args: TryFrom<ReadResourceRequestParams, Error = Error> + Send + Sync,
{
    #[inline]
    fn call(&self, params: HandlerParams) -> BoxFuture<'_, Result<ReadResourceResult, Error>> {
        let HandlerParams::Resource(params) = params else {
            unreachable!()
        };
        Box::pin(async move {
            //let mut iter = params.args.into_iter().flatten().next();
            let args = Args::try_from(params)?;
            self.func.call(args).await.try_into().map_err(Into::into)
        })
    }
}

impl Debug for ResourceTemplate {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceTemplate")
            .field("uri_template", &self.uri_template)
            .field("name", &self.name)
            .field("title", &self.title)
            .field("descr", &self.descr)
            .field("mime", &self.mime)
            .field("annotations", &self.annotations)
            .field("meta", &self.meta)
            .finish()
    }
}

#[cfg(feature = "server")]
impl ResourceTemplate {
    /// Creates a template matching the URIs of `uri`, named `name`, with nothing else set.
    ///
    /// A `{name}` segment of `uri` matches one path segment and is handed to the read handler
    /// as an argument. [`App::map_resource`](crate::App::map_resource) creates one and
    /// registers its handler.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceTemplate;
    ///
    /// let template = ResourceTemplate::new("file:///logs/{date}", "log");
    /// assert_eq!(template.name, "log");
    /// ```
    #[inline]
    pub fn new<U: Into<Uri>, S: Into<String>>(uri: U, name: S) -> Self {
        Self {
            uri_template: uri.into(),
            name: name.into(),
            title: None,
            mime: None,
            descr: None,
            annotations: None,
            meta: None,
            icons: None,
            #[cfg(feature = "http-server")]
            required: Default::default(),
        }
    }

    /// Sets a human-readable title, which a client shows in place of the name.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let mut app = App::new();
    /// app.map_resource("file:///logs/{date}", "log", |date: String| async move {
    ///     (format!("file:///logs/{date}"), format!("Log for {date}"))
    /// })
    /// .with_title("Daily log");
    /// ```
    pub fn with_title(&mut self, title: impl Into<String>) -> &mut Self {
        self.title = Some(title.into());
        self
    }

    /// Sets a description of the resources the template matches, which a model may read.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let mut app = App::new();
    /// app.map_resource("file:///logs/{date}", "log", |date: String| async move {
    ///     (format!("file:///logs/{date}"), format!("Log for {date}"))
    /// })
    /// .with_description("The server log of one day, as YYYY-MM-DD.");
    /// ```
    pub fn with_description(&mut self, description: &str) -> &mut Self {
        self.descr = Some(description.into());
        self
    }

    /// Sets the MIME type of the contents of every resource the template matches.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let mut app = App::new();
    /// app.map_resource("file:///logs/{date}", "log", |date: String| async move {
    ///     (format!("file:///logs/{date}"), format!("Log for {date}"))
    /// })
    /// .with_mime("text/plain");
    /// ```
    pub fn with_mime(&mut self, mime: &str) -> &mut Self {
        self.mime = Some(mime.into());
        self
    }

    /// Sets the annotations that tell the client how to use or show the resources, configured
    /// by `config`.
    ///
    /// `config` takes empty annotations and returns them changed.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, types::Role};
    ///
    /// let mut app = App::new();
    /// app.map_resource("file:///logs/{date}", "log", |date: String| async move {
    ///     (format!("file:///logs/{date}"), format!("Log for {date}"))
    /// })
    /// .with_annotations(|a| a.with_audience(Role::Assistant).with_priority(0.3));
    /// ```
    pub fn with_annotations<F>(&mut self, config: F) -> &mut Self
    where
        F: FnOnce(Annotations) -> Annotations,
    {
        self.annotations = Some(config(Default::default()));
        self
    }

    /// Sets the roles allowed to read the resources: a caller whose access token has any one
    /// of them may.
    ///
    /// A caller with none of them is refused. Without roles, permissions or scopes the
    /// resources are open to every caller.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let mut app = App::new();
    /// app.map_resource("file:///logs/{date}", "log", |date: String| async move {
    ///     (format!("file:///logs/{date}"), format!("Log for {date}"))
    /// })
    /// .with_roles(["admin"]);
    /// ```
    #[cfg(feature = "http-server")]
    pub fn with_roles<T, I>(&mut self, roles: T) -> &mut Self
    where
        T: IntoIterator<Item = I>,
        I: Into<String>,
    {
        self.required.set_roles(roles);
        self
    }

    /// Sets the permissions allowed to read the resources: a caller whose access token has any
    /// one of them may.
    ///
    /// A caller with none of them is refused. Without roles, permissions or scopes the
    /// resources are open to every caller.
    ///
    /// # Example
    /// ```no_run
    /// use neva::App;
    ///
    /// let mut app = App::new();
    /// app.map_resource("file:///logs/{date}", "log", |date: String| async move {
    ///     (format!("file:///logs/{date}"), format!("Log for {date}"))
    /// })
    /// .with_permissions(["logs:read"]);
    /// ```
    #[cfg(feature = "http-server")]
    pub fn with_permissions<T, I>(&mut self, permissions: T) -> &mut Self
    where
        T: IntoIterator<Item = I>,
        I: Into<String>,
    {
        self.required.set_permissions(permissions);
        self
    }

    /// Sets the scopes a caller's access token must grant to read the
    /// resource.
    ///
    /// Every scope listed is required; a token short of some is refused with
    /// a `403` step-up challenge over HTTP. See
    /// [`Tool::with_scopes`](crate::types::Tool::with_scopes).
    ///
    /// # Examples
    /// ```no_run
    /// use neva::App;
    ///
    /// let mut app = App::new();
    /// app.map_resource("notes://{id}", "note", |id: String| async move {
    ///     (format!("notes://{id}"), format!("Note {id}"))
    /// })
    /// .with_scopes(["notes:read"]);
    /// ```
    #[cfg(feature = "http-server")]
    pub fn with_scopes<T, I>(&mut self, scopes: T) -> &mut Self
    where
        T: IntoIterator<Item = I>,
        I: Into<String>,
    {
        self.required.set_scopes(scopes);
        self
    }

    /// Sets the icons a client may show for the template, replacing any set before.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{App, types::Icon};
    ///
    /// let mut app = App::new();
    /// app.map_resource("file:///logs/{date}", "log", |date: String| async move {
    ///     (format!("file:///logs/{date}"), format!("Log for {date}"))
    /// })
    /// .with_icons([Icon::new("https://example.com/log.png")]);
    /// ```
    pub fn with_icons(&mut self, icons: impl IntoIterator<Item = Icon>) -> &mut Self {
        self.icons = Some(icons.into_iter().collect());
        self
    }

    /// Sets the MCP Apps metadata carried on this template's
    /// `resources/templates/list` entry.
    ///
    /// Applies to every resource the template generates. Per-response overrides
    /// belong on the content item the handler returns -- see
    /// [`ResourceContents::with_ui`](crate::types::ResourceContents::with_ui).
    ///
    /// Merges into `_meta` rather than replacing it.
    ///
    /// # Examples
    /// ```no_run
    /// use neva::{App, types::{APP_MIME_TYPE, TextResourceContents, UiResourceMeta}};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut app = App::new();
    ///
    /// app.map_resource("ui://report/{id}", "report", |id: String| async move {
    ///     TextResourceContents::new(format!("ui://report/{id}"), "<!doctype html>...")
    ///         .with_mime(APP_MIME_TYPE)
    /// })
    /// .with_mime(APP_MIME_TYPE)
    /// .with_ui(UiResourceMeta::new().with_prefers_border(true));
    ///
    /// # app.run().await;
    /// # }
    /// ```
    #[cfg(feature = "apps")]
    pub fn with_ui(&mut self, ui: crate::types::UiResourceMeta) -> &mut Self {
        crate::types::apps::set_ui_meta(&mut self.meta, &ui);
        self
    }
}

/// MCP Apps: reading the `_meta.ui` block off a resource template.
#[cfg(feature = "apps")]
impl ResourceTemplate {
    /// The template's MCP Apps metadata, or `None` when it has none or when the
    /// block does not parse.
    ///
    /// # Examples
    /// ```
    /// # #[cfg(feature = "server")] {
    /// use neva::types::ResourceTemplate;
    ///
    /// assert!(ResourceTemplate::new("res://{id}", "plain").ui().is_none());
    /// # }
    /// ```
    #[inline]
    pub fn ui(&self) -> Option<crate::types::UiResourceMeta> {
        crate::types::apps::get_ui_meta(self.meta.as_ref())
    }
}

#[cfg(test)]
mod tests {}
