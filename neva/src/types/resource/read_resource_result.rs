//! Types and utils for handling read resource results

use crate::types::helpers::{
    deserialize_base64_as_bytes, deserialize_value_from_string, serialize_bytes_as_base64,
    serialize_value_as_string,
};
use crate::types::{Annotations, Uri};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
// `ResourceContents::json` is a reader, so both roles need these.
#[cfg(feature = "server")]
use crate::types::{IntoResponse, RequestId, Response};
#[cfg(any(feature = "server", feature = "client"))]
use {
    crate::error::{Error, ErrorCode},
    serde::de::DeserializeOwned,
};

const CHUNK_SIZE: usize = 8192;

/// The server's response to a resources/read request from the client.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Serialize, Deserialize)]
pub struct ReadResourceResult {
    /// A list of ResourceContents that this resource contains.
    pub contents: Vec<ResourceContents>,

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

/// Represents the content of a resource.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ResourceContents {
    /// Represents a text resource content
    Text(TextResourceContents),

    /// Represents a JSON resource content
    Json(JsonResourceContents),

    /// Represents a blob resource content
    Blob(BlobResourceContents),

    /// Represents an empty/unknown resource content
    Empty(EmptyResourceContents),
}

/// Represents a blob resource content
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlobResourceContents {
    /// The URI of the resource.
    pub uri: Uri,

    /// Raw binary data of the resource.
    ///
    /// **Note:** will be serialized as a base64-encoded string
    #[serde(
        serialize_with = "serialize_bytes_as_base64",
        deserialize_with = "deserialize_base64_as_bytes"
    )]
    pub blob: Bytes,

    /// Intended for UI and end-user contexts - optimized to be human-readable and easily understood,
    /// even by those unfamiliar with domain-specific terminology.
    ///
    /// If not provided, the name should be used for display (except for Tool,
    /// where `annotations.title` should be given precedence over using `name`, if present).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// The MIME type of content.
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,

    /// Optional annotations for the client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,

    /// Metadata reserved by MCP for protocol-level metadata.
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

/// Represents a text resource content
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextResourceContents {
    /// The URI of the resource.
    pub uri: Uri,

    /// The text content of the resource.
    pub text: String,

    /// Intended for UI and end-user contexts - optimized to be human-readable and easily understood,
    /// even by those unfamiliar with domain-specific terminology.
    ///
    /// If not provided, the name should be used for display (except for Tool,
    /// where `annotations.title` should be given precedence over using `name`, if present).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// The MIME type of content.
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,

    /// Optional annotations for the client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,

    /// Metadata reserved by MCP for protocol-level metadata.
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

/// Represents a JSON resource content
///
/// > **Note:** This is a specialization of [`TextResourceContents`] for JSON content.
///
/// See the [schema](https://github.com/modelcontextprotocol/specification/blob/main/schema/) for details
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonResourceContents {
    /// The URI of the resource.
    pub uri: Uri,

    /// The JSON content of the resource.
    #[serde(
        rename = "text",
        serialize_with = "serialize_value_as_string",
        deserialize_with = "deserialize_value_from_string"
    )]
    pub value: serde_json::Value,

    /// Intended for UI and end-user contexts - optimized to be human-readable and easily understood,
    /// even by those unfamiliar with domain-specific terminology.
    ///
    /// If not provided, the name should be used for display (except for Tool,
    /// where `annotations.title` should be given precedence over using `name`, if present).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// The MIME type of content.
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,

    /// Optional annotations for the client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,

    /// Metadata reserved by MCP for protocol-level metadata.
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

/// Represents an empty/unknown resource content
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmptyResourceContents {
    /// The URI of the resource.
    pub uri: Uri,

    /// Intended for UI and end-user contexts - optimized to be human-readable and easily understood,
    /// even by those unfamiliar with domain-specific terminology.
    ///
    /// If not provided, the name should be used for display (except for Tool,
    /// where `annotations.title` should be given precedence over using `name`, if present).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// The MIME type of content.
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,

    /// Optional annotations for the client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,

    /// Metadata reserved by MCP for protocol-level metadata.
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

#[cfg(feature = "server")]
impl IntoResponse for ReadResourceResult {
    #[inline]
    fn into_response(self, req_id: RequestId) -> Response {
        match serde_json::to_value(self) {
            Ok(v) => Response::success(req_id, v),
            Err(err) => Response::error(req_id, err.into()),
        }
    }
}

impl Default for ReadResourceResult {
    #[inline]
    fn default() -> Self {
        Self {
            contents: Vec::with_capacity(8),
            #[cfg(not(feature = "legacy-spec"))]
            ttl_ms: crate::types::cache::DEFAULT_TTL_MS,
            #[cfg(not(feature = "legacy-spec"))]
            cache_scope: crate::types::CacheScope::Private,
        }
    }
}

impl From<TextResourceContents> for ResourceContents {
    #[inline]
    fn from(value: TextResourceContents) -> Self {
        Self::Text(value)
    }
}

impl From<JsonResourceContents> for ResourceContents {
    #[inline]
    fn from(value: JsonResourceContents) -> Self {
        Self::Json(value)
    }
}

impl From<BlobResourceContents> for ResourceContents {
    #[inline]
    fn from(value: BlobResourceContents) -> Self {
        Self::Blob(value)
    }
}

#[cfg(feature = "server")]
impl<T1, T2> From<(T1, T2)> for TextResourceContents
where
    T1: Into<Uri>,
    T2: Into<String>,
{
    #[inline]
    fn from((uri, text): (T1, T2)) -> Self {
        Self {
            uri: uri.into(),
            text: text.into(),
            mime: Some("text/plain".into()),
            title: None,
            annotations: None,
            meta: None,
        }
    }
}

#[cfg(feature = "server")]
impl<T1, T2, T3> From<(T1, T2, T3)> for TextResourceContents
where
    T1: Into<Uri>,
    T2: Into<String>,
    T3: Into<String>,
{
    #[inline]
    fn from((uri, mime, text): (T1, T2, T3)) -> Self {
        Self {
            uri: uri.into(),
            text: text.into(),
            mime: Some(mime.into()),
            title: None,
            annotations: None,
            meta: None,
        }
    }
}

#[cfg(feature = "server")]
impl<T1, T2> From<(T1, T2)> for ResourceContents
where
    T1: Into<Uri>,
    T2: Into<String>,
{
    #[inline]
    fn from(pair: (T1, T2)) -> Self {
        Self::Text(TextResourceContents::from(pair))
    }
}

#[cfg(feature = "server")]
impl<T1, T2, T3> From<(T1, T2, T3)> for ResourceContents
where
    T1: Into<Uri>,
    T2: Into<String>,
    T3: Into<String>,
{
    #[inline]
    fn from(triplet: (T1, T2, T3)) -> Self {
        Self::Text(TextResourceContents::from(triplet))
    }
}

#[cfg(feature = "server")]
impl<T> From<T> for ReadResourceResult
where
    T: Into<ResourceContents>,
{
    #[inline]
    fn from(content: T) -> Self {
        Self {
            contents: vec![content.into()],
            #[cfg(not(feature = "legacy-spec"))]
            ttl_ms: crate::types::cache::DEFAULT_TTL_MS,
            #[cfg(not(feature = "legacy-spec"))]
            cache_scope: crate::types::CacheScope::Private,
        }
    }
}

#[cfg(feature = "server")]
impl<T, E> TryFrom<Result<T, E>> for ReadResourceResult
where
    T: Into<ReadResourceResult>,
    E: Into<Error>,
{
    type Error = E;

    #[inline]
    fn try_from(value: Result<T, E>) -> Result<Self, Self::Error> {
        match value {
            Ok(ok) => Ok(ok.into()),
            Err(err) => Err(err),
        }
    }
}

#[cfg(feature = "server")]
impl<T> From<Vec<T>> for ReadResourceResult
where
    T: Into<ResourceContents>,
{
    #[inline]
    fn from(vec: Vec<T>) -> Self {
        Self {
            contents: vec.into_iter().map(Into::into).collect(),
            #[cfg(not(feature = "legacy-spec"))]
            ttl_ms: crate::types::cache::DEFAULT_TTL_MS,
            #[cfg(not(feature = "legacy-spec"))]
            cache_scope: crate::types::CacheScope::Private,
        }
    }
}

#[cfg(feature = "server")]
impl<const N: usize, T> From<[T; N]> for ReadResourceResult
where
    T: Into<ResourceContents>,
{
    #[inline]
    fn from(vec: [T; N]) -> Self {
        Self {
            contents: vec.into_iter().map(Into::into).collect(),
            #[cfg(not(feature = "legacy-spec"))]
            ttl_ms: crate::types::cache::DEFAULT_TTL_MS,
            #[cfg(not(feature = "legacy-spec"))]
            cache_scope: crate::types::CacheScope::Private,
        }
    }
}

#[cfg(feature = "server")]
impl ReadResourceResult {
    /// Creates a result with no contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::{ReadResourceResult, TextResourceContents};
    ///
    /// let result = ReadResourceResult::new()
    ///     .with_content(TextResourceContents::new("res://readme", "Read me first."));
    /// assert_eq!(result.contents.len(), 1);
    /// ```
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `content` to the result, after the contents it has.
    ///
    /// # Example
    /// ```
    /// use neva::types::{ReadResourceResult, TextResourceContents};
    ///
    /// let result = ReadResourceResult::new()
    ///     .with_content(TextResourceContents::new("res://readme", "Read me first."))
    ///     .with_content(("res://license", "MIT"));
    /// assert_eq!(result.contents.len(), 2);
    /// ```
    #[inline]
    pub fn with_content(mut self, content: impl Into<ResourceContents>) -> Self {
        self.contents.push(content.into());
        self
    }

    /// Adds several contents to the result, after the contents it has.
    ///
    /// # Example
    /// ```
    /// use neva::types::{ReadResourceResult, TextResourceContents};
    ///
    /// let result = ReadResourceResult::new().with_contents([
    ///     TextResourceContents::new("res://a", "first"),
    ///     TextResourceContents::new("res://b", "second"),
    /// ]);
    /// assert_eq!(result.contents.len(), 2);
    /// ```
    pub fn with_contents<T, I>(mut self, contents: T) -> Self
    where
        T: IntoIterator<Item = I>,
        I: Into<ResourceContents>,
    {
        self.contents.extend(contents.into_iter().map(Into::into));
        self
    }
}

// Reading a `resources/read` result is what a *client* does, and the
// accessors below are the ergonomic way to do it -- gating them on `server`
// left a client-only build matching on variants and touching fields by hand.
#[cfg(any(feature = "server", feature = "client"))]
impl ResourceContents {
    /// Creates contents for `uri` with no data yet.
    ///
    /// The data is given with [`with_text`](Self::with_text), [`with_json`](Self::with_json) or
    /// [`with_blob`](Self::with_blob).
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://greeting").with_text("Hello");
    /// assert_eq!(contents.text(), Some("Hello"));
    /// ```
    #[inline]
    pub fn new(uri: impl Into<Uri>) -> Self {
        Self::Empty(EmptyResourceContents::new(uri))
    }

    /// Returns the URI of the resource the contents belong to.
    #[inline]
    pub fn uri(&self) -> &Uri {
        match self {
            Self::Text(text) => &text.uri,
            Self::Json(json) => &json.uri,
            Self::Blob(blob) => &blob.uri,
            Self::Empty(empty) => &empty.uri,
        }
    }

    /// Returns the text of the contents: the text of text contents, the string of JSON
    /// contents that hold one, and `None` otherwise.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://greeting").with_text("Hello");
    /// assert_eq!(contents.text(), Some("Hello"));
    /// ```
    #[inline]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(&text.text),
            Self::Json(json) => json.value.as_str(),
            Self::Blob(_) => None,
            Self::Empty(_) => None,
        }
    }

    /// Returns the title of the contents, if one is set.
    #[inline]
    pub fn title(&self) -> Option<&str> {
        match self {
            Self::Text(text) => text.title.as_deref(),
            Self::Json(json) => json.title.as_deref(),
            Self::Blob(blob) => blob.title.as_deref(),
            Self::Empty(empty) => empty.title.as_deref(),
        }
    }

    /// Returns the annotations of the contents, if any are set.
    #[inline]
    pub fn annotations(&self) -> Option<&Annotations> {
        match self {
            Self::Text(text) => text.annotations.as_ref(),
            Self::Json(json) => json.annotations.as_ref(),
            Self::Blob(blob) => blob.annotations.as_ref(),
            Self::Empty(empty) => empty.annotations.as_ref(),
        }
    }

    /// Returns the bytes of blob contents, and `None` for any other kind.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://logo").with_blob(vec![0x89, 0x50, 0x4e, 0x47]);
    /// assert_eq!(contents.blob(), Some(&[0x89, 0x50, 0x4e, 0x47][..]));
    /// ```
    #[inline]
    pub fn blob(&self) -> Option<&[u8]> {
        match self {
            Self::Blob(blob) => Some(&blob.blob),
            Self::Json(_) => None,
            Self::Text(_) => None,
            Self::Empty(_) => None,
        }
    }

    /// Deserializes the contents into `T`: JSON contents as they are, text contents parsed as
    /// JSON.
    ///
    /// # Errors
    /// if the contents are a blob or empty, or do not deserialize into `T`.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// #[derive(serde::Deserialize)]
    /// struct Config {
    ///     port: u16,
    /// }
    ///
    /// let contents = ResourceContents::new("res://config")
    ///     .with_json(serde_json::json!({ "port": 8080 }));
    /// let config: Config = contents.json()?;
    /// assert_eq!(config.port, 8080);
    /// # Ok::<(), neva::error::Error>(())
    /// ```
    #[inline]
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        match self {
            Self::Text(text) => serde_json::from_str(&text.text).map_err(Error::from),
            Self::Json(json) => serde_json::from_value(json.value.clone()).map_err(Error::from),
            Self::Blob(_) => Err(Error::new(
                ErrorCode::InvalidRequest,
                "Cannot deserialize blob",
            )),
            Self::Empty(_) => Err(Error::new(
                ErrorCode::InvalidRequest,
                "Cannot empty resource",
            )),
        }
    }

    /// Returns the MIME type of the contents, if one is set.
    #[inline]
    pub fn mime(&self) -> Option<&str> {
        match self {
            Self::Text(text) => text.mime.as_deref(),
            Self::Json(json) => json.mime.as_deref(),
            Self::Blob(blob) => blob.mime.as_deref(),
            Self::Empty(empty) => empty.mime.as_deref(),
        }
    }

    /// Sets the MIME type of the contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://page")
    ///     .with_text("<h1>Hello</h1>")
    ///     .with_mime("text/html");
    /// assert_eq!(contents.mime(), Some("text/html"));
    /// ```
    #[inline]
    pub fn with_mime(mut self, mime: impl Into<String>) -> Self {
        match self {
            Self::Text(ref mut text) => text.mime = Some(mime.into()),
            Self::Json(ref mut json) => json.mime = Some(mime.into()),
            Self::Blob(ref mut blob) => blob.mime = Some(mime.into()),
            Self::Empty(ref mut empty) => empty.mime = Some(mime.into()),
        }
        self
    }

    /// Sets a human-readable title for the contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://readme")
    ///     .with_text("Read me first.")
    ///     .with_title("README");
    /// assert_eq!(contents.title(), Some("README"));
    /// ```
    #[inline]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        match self {
            Self::Text(ref mut text) => text.title = Some(title.into()),
            Self::Json(ref mut json) => json.title = Some(title.into()),
            Self::Blob(ref mut blob) => blob.title = Some(title.into()),
            Self::Empty(ref mut empty) => empty.title = Some(title.into()),
        }
        self
    }

    /// Sets the annotations that tell the client how to use or show the contents, configured
    /// by `config`.
    ///
    /// `config` takes empty annotations and returns them changed.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    /// use neva::types::Role;
    ///
    /// let contents = ResourceContents::new("res://notes")
    ///     .with_text("Internal notes.")
    ///     .with_annotations(|a| a.with_audience(Role::Assistant).with_priority(0.2));
    /// assert!(contents.annotations().is_some());
    /// ```
    #[inline]
    pub fn with_annotations<F>(self, config: F) -> Self
    where
        F: FnOnce(Annotations) -> Annotations,
    {
        match self {
            Self::Text(text) => Self::Text(text.with_annotations(config)),
            Self::Json(json) => Self::Json(json.with_annotations(config)),
            Self::Blob(blob) => Self::Blob(blob.with_annotations(config)),
            Self::Empty(empty) => Self::Empty(empty.with_annotations(config)),
        }
    }

    /// Sets the MCP Apps metadata on this content item.
    ///
    /// This is the authoritative place for a `ui://` resource's security
    /// configuration: when the `resources/list` entry carries a block too, the
    /// **content item wins**. Prefer it whenever the metadata is dynamic or
    /// varies per response.
    ///
    /// Merges into `_meta` rather than replacing it.
    ///
    /// # Examples
    /// ```
    /// use neva::types::{APP_MIME_TYPE, ResourceContents, UiCsp, UiResourceMeta};
    ///
    /// let contents = ResourceContents::new("ui://weather/dashboard")
    ///     .with_text("<!doctype html><title>Weather</title>")
    ///     .with_mime(APP_MIME_TYPE)
    ///     .with_ui(UiResourceMeta::new()
    ///         .with_csp(UiCsp::new().with_connect_domains(["https://api.example.com"])));
    ///
    /// assert!(contents.ui().is_some());
    /// ```
    #[cfg(all(feature = "apps", feature = "server"))]
    #[inline]
    pub fn with_ui(mut self, ui: crate::types::UiResourceMeta) -> Self {
        crate::types::apps::set_ui_meta(self.meta_mut(), &ui);
        self
    }

    /// The content item's MCP Apps metadata, or `None` when it has none or when
    /// the block does not parse.
    ///
    /// # Examples
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// assert!(ResourceContents::new("res://plain").ui().is_none());
    /// ```
    #[cfg(feature = "apps")]
    #[inline]
    pub fn ui(&self) -> Option<crate::types::UiResourceMeta> {
        crate::types::apps::get_ui_meta(self.meta_ref())
    }

    /// Sets the MIME type in place.
    ///
    /// The fluent [`Self::with_mime`] consumes `self`; the server's MCP Apps
    /// path needs to correct a content item it already holds.
    #[cfg(all(feature = "apps", feature = "server"))]
    #[inline]
    pub(crate) fn set_mime(&mut self, mime: impl Into<String>) {
        let mime = mime.into();
        match self {
            Self::Text(text) => text.mime = Some(mime),
            Self::Json(json) => json.mime = Some(mime),
            Self::Blob(blob) => blob.mime = Some(mime),
            Self::Empty(empty) => empty.mime = Some(mime),
        }
    }

    /// Sets the MCP Apps metadata in place.
    ///
    /// The server's fallback path: a `#[resource(ui_meta = ..)]` block lives on
    /// the resource *template*, and a handler returning plain contents would
    /// otherwise answer `resources/read` without it.
    #[cfg(all(feature = "apps", feature = "server"))]
    #[inline]
    pub(crate) fn set_ui(&mut self, ui: &crate::types::UiResourceMeta) {
        crate::types::apps::set_ui_meta(self.meta_mut(), ui);
    }

    /// The `_meta` of whichever variant this is.
    #[cfg(feature = "apps")]
    #[inline]
    fn meta_ref(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Text(text) => text.meta.as_ref(),
            Self::Json(json) => json.meta.as_ref(),
            Self::Blob(blob) => blob.meta.as_ref(),
            Self::Empty(empty) => empty.meta.as_ref(),
        }
    }

    /// The `_meta` of whichever variant this is, mutably.
    #[cfg(all(feature = "apps", feature = "server"))]
    #[inline]
    fn meta_mut(&mut self) -> &mut Option<serde_json::Value> {
        match self {
            Self::Text(text) => &mut text.meta,
            Self::Json(json) => &mut json.meta,
            Self::Blob(blob) => &mut blob.meta,
            Self::Empty(empty) => &mut empty.meta,
        }
    }

    /// Makes these text contents holding `text`.
    ///
    /// The URI, title, annotations and metadata stay. The MIME type stays on text contents
    /// and on empty contents that have one, and is `text/plain` otherwise.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://greeting").with_text("Hello");
    /// assert_eq!(contents.text(), Some("Hello"));
    /// assert_eq!(contents.mime(), Some("text/plain"));
    /// ```
    #[inline]
    pub fn with_text(self, text: impl Into<String>) -> Self {
        let text = text.into();
        match self {
            Self::Text(content) => Self::Text(TextResourceContents {
                uri: content.uri,
                mime: content.mime,
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                text,
            }),
            Self::Json(content) => Self::Text(TextResourceContents {
                uri: content.uri,
                mime: Some("text/plain".into()),
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                text,
            }),
            Self::Blob(content) => Self::Text(TextResourceContents {
                uri: content.uri,
                mime: Some("text/plain".into()),
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                text,
            }),
            Self::Empty(content) => Self::Text(TextResourceContents {
                uri: content.uri,
                mime: content.mime.or_else(|| Some("text/plain".into())),
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                text,
            }),
        }
    }

    /// Makes these blob contents holding `blob`.
    ///
    /// The URI, title, annotations and metadata stay. The MIME type stays on text and JSON
    /// contents and is cleared otherwise.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://logo")
    ///     .with_blob(vec![0x89, 0x50, 0x4e, 0x47])
    ///     .with_mime("image/png");
    /// assert_eq!(contents.blob().map(<[u8]>::len), Some(4));
    /// ```
    #[inline]
    pub fn with_blob(self, blob: impl Into<Bytes>) -> Self {
        let blob = blob.into();
        match self {
            Self::Text(content) => Self::Blob(BlobResourceContents {
                uri: content.uri,
                mime: content.mime,
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                blob,
            }),
            Self::Json(content) => Self::Blob(BlobResourceContents {
                uri: content.uri,
                mime: content.mime,
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                blob,
            }),
            Self::Blob(content) => Self::Blob(BlobResourceContents {
                uri: content.uri,
                mime: None,
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                blob,
            }),
            Self::Empty(content) => Self::Blob(BlobResourceContents {
                uri: content.uri,
                mime: None,
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                blob,
            }),
        }
    }

    /// Makes these JSON contents holding `data`.
    ///
    /// The URI, title, annotations and metadata stay. The MIME type stays on JSON contents and
    /// on empty contents that have one, and is `application/json` otherwise.
    ///
    /// # Panics
    /// if `data` cannot be serialized to JSON, such as a map with non-string keys.
    ///
    /// # Example
    /// ```
    /// use neva::types::ResourceContents;
    ///
    /// let contents = ResourceContents::new("res://config")
    ///     .with_json(serde_json::json!({ "port": 8080 }));
    /// assert_eq!(contents.mime(), Some("application/json"));
    /// ```
    #[inline]
    pub fn with_json<T: Serialize>(self, data: T) -> Self {
        let value = serde_json::to_value(data).expect("Failed to serialize JSON");
        match self {
            Self::Text(content) => Self::Json(JsonResourceContents {
                uri: content.uri,
                mime: Some("application/json".into()),
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                value,
            }),
            Self::Json(content) => Self::Json(JsonResourceContents {
                uri: content.uri,
                mime: content.mime.or_else(|| Some("application/json".into())),
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                value,
            }),
            Self::Blob(content) => Self::Json(JsonResourceContents {
                uri: content.uri,
                mime: Some("application/json".into()),
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                value,
            }),
            Self::Empty(content) => Self::Json(JsonResourceContents {
                uri: content.uri,
                mime: content.mime.or_else(|| Some("application/json".into())),
                title: content.title,
                annotations: content.annotations,
                meta: content.meta,
                value,
            }),
        }
    }
}

impl TextResourceContents {
    /// Creates text contents of the resource at `uri`, with the MIME type `text/plain`.
    ///
    /// # Example
    /// ```
    /// use neva::types::TextResourceContents;
    ///
    /// let contents = TextResourceContents::new("res://readme", "Read me first.");
    /// assert_eq!(contents.text, "Read me first.");
    /// ```
    #[inline]
    pub fn new(uri: impl Into<Uri>, text: impl Into<String>) -> Self {
        Self {
            uri: uri.into(),
            text: text.into(),
            mime: Some("text/plain".into()),
            title: None,
            annotations: None,
            meta: None,
        }
    }

    /// Sets the MIME type of the contents.
    ///
    /// Default: `text/plain`.
    ///
    /// # Example
    /// ```
    /// use neva::types::TextResourceContents;
    ///
    /// let contents = TextResourceContents::new("res://page", "<h1>Hello</h1>")
    ///     .with_mime("text/html");
    /// assert_eq!(contents.mime.as_deref(), Some("text/html"));
    /// ```
    #[inline]
    pub fn with_mime(mut self, mime: impl Into<String>) -> Self {
        self.mime = Some(mime.into());
        self
    }

    /// Sets a human-readable title for the contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::TextResourceContents;
    ///
    /// let contents = TextResourceContents::new("res://readme", "Read me first.")
    ///     .with_title("README");
    /// assert_eq!(contents.title.as_deref(), Some("README"));
    /// ```
    #[inline]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the annotations that tell the client how to use or show the contents, configured
    /// by `config`.
    ///
    /// `config` takes empty annotations and returns them changed.
    ///
    /// # Example
    /// ```
    /// use neva::types::{Role, TextResourceContents};
    ///
    /// let contents = TextResourceContents::new("res://notes", "Internal notes.")
    ///     .with_annotations(|a| a.with_audience(Role::Assistant));
    /// assert!(contents.annotations.is_some());
    /// ```
    pub fn with_annotations<F>(mut self, config: F) -> Self
    where
        F: FnOnce(Annotations) -> Annotations,
    {
        self.annotations = Some(config(Default::default()));
        self
    }

    /// Sets the MCP Apps metadata on this content item.
    ///
    /// The HTML variant is what a `ui://` resource is served as, so this is the
    /// usual place a security block lands. Merges into `_meta` rather than
    /// replacing it.
    ///
    /// # Examples
    /// ```
    /// use neva::types::{APP_MIME_TYPE, TextResourceContents, UiResourceMeta};
    ///
    /// let contents = TextResourceContents::new("ui://clock/app.html", "<!doctype html>")
    ///     .with_mime(APP_MIME_TYPE)
    ///     .with_ui(UiResourceMeta::new().with_prefers_border(true));
    ///
    /// assert!(contents.meta.is_some());
    /// ```
    #[cfg(feature = "apps")]
    pub fn with_ui(mut self, ui: crate::types::UiResourceMeta) -> Self {
        crate::types::apps::set_ui_meta(&mut self.meta, &ui);
        self
    }

    /// The content item's MCP Apps metadata, or `None` when it has none or when
    /// the block does not parse.
    ///
    /// # Examples
    /// ```
    /// use neva::types::{TextResourceContents, UiResourceMeta};
    ///
    /// let contents = TextResourceContents::new("ui://clock/app.html", "<!doctype html>")
    ///     .with_ui(UiResourceMeta::new().with_prefers_border(true));
    ///
    /// assert_eq!(contents.ui().and_then(|ui| ui.prefers_border), Some(true));
    /// ```
    #[cfg(feature = "apps")]
    pub fn ui(&self) -> Option<crate::types::UiResourceMeta> {
        crate::types::apps::get_ui_meta(self.meta.as_ref())
    }
}

impl JsonResourceContents {
    /// Creates JSON contents of the resource at `uri` holding `value`, with the MIME type
    /// `text/plain`.
    ///
    /// # Panics
    /// if `value` cannot be serialized to JSON, such as a map with non-string keys.
    ///
    /// # Example
    /// ```
    /// use neva::types::resource::JsonResourceContents;
    ///
    /// let config = serde_json::json!({ "port": 8080 });
    /// let contents = JsonResourceContents::new("res://config", config)
    ///     .with_mime("application/json");
    /// assert_eq!(contents.value["port"], 8080);
    /// ```
    #[inline]
    pub fn new<T: Serialize>(uri: impl Into<Uri>, value: T) -> Self {
        Self {
            uri: uri.into(),
            value: serde_json::to_value(value).expect("Failed to serialize JSON"),
            mime: Some("text/plain".into()),
            title: None,
            annotations: None,
            meta: None,
        }
    }

    /// Sets the MIME type of the contents.
    ///
    /// Default: `text/plain`.
    ///
    /// # Example
    /// ```
    /// use neva::types::resource::JsonResourceContents;
    ///
    /// let config = serde_json::json!({ "port": 8080 });
    /// let contents = JsonResourceContents::new("res://config", config)
    ///     .with_mime("application/json");
    /// assert_eq!(contents.mime.as_deref(), Some("application/json"));
    /// ```
    #[inline]
    pub fn with_mime(mut self, mime: impl Into<String>) -> Self {
        self.mime = Some(mime.into());
        self
    }

    /// Sets a human-readable title for the contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::resource::JsonResourceContents;
    ///
    /// let config = serde_json::json!({ "port": 8080 });
    /// let contents = JsonResourceContents::new("res://config", config)
    ///     .with_title("Server config");
    /// assert_eq!(contents.title.as_deref(), Some("Server config"));
    /// ```
    #[inline]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the annotations that tell the client how to use or show the contents, configured
    /// by `config`.
    ///
    /// `config` takes empty annotations and returns them changed.
    ///
    /// # Example
    /// ```
    /// use neva::types::resource::JsonResourceContents;
    ///
    /// let config = serde_json::json!({ "port": 8080 });
    /// let contents = JsonResourceContents::new("res://config", config)
    ///     .with_annotations(|a| a.with_priority(0.9));
    /// assert!(contents.annotations.is_some());
    /// ```
    pub fn with_annotations<F>(mut self, config: F) -> Self
    where
        F: FnOnce(Annotations) -> Annotations,
    {
        self.annotations = Some(config(Default::default()));
        self
    }
}

impl BlobResourceContents {
    /// Creates blob contents of the resource at `uri` holding `blob`, with no MIME type.
    ///
    /// # Example
    /// ```
    /// use neva::types::BlobResourceContents;
    ///
    /// let contents = BlobResourceContents::new("res://logo", vec![0x89, 0x50, 0x4e, 0x47])
    ///     .with_mime("image/png");
    /// assert_eq!(contents.as_slice().len(), 4);
    /// ```
    #[inline]
    pub fn new(uri: impl Into<Uri>, blob: impl Into<Bytes>) -> Self {
        Self {
            uri: uri.into(),
            blob: blob.into(),
            mime: None,
            title: None,
            annotations: None,
            meta: None,
        }
    }

    /// Sets the MIME type of the contents.
    ///
    /// Default: none.
    ///
    /// # Example
    /// ```
    /// use neva::types::BlobResourceContents;
    ///
    /// let contents = BlobResourceContents::new("res://logo", vec![0x89, 0x50, 0x4e, 0x47])
    ///     .with_mime("image/png");
    /// assert_eq!(contents.mime.as_deref(), Some("image/png"));
    /// ```
    #[inline]
    pub fn with_mime(mut self, mime: impl Into<String>) -> Self {
        self.mime = Some(mime.into());
        self
    }

    /// Sets a human-readable title for the contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::BlobResourceContents;
    ///
    /// let contents = BlobResourceContents::new("res://logo", vec![0x89, 0x50, 0x4e, 0x47])
    ///     .with_title("Logo");
    /// assert_eq!(contents.title.as_deref(), Some("Logo"));
    /// ```
    #[inline]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the annotations that tell the client how to use or show the contents, configured
    /// by `config`.
    ///
    /// `config` takes empty annotations and returns them changed.
    ///
    /// # Example
    /// ```
    /// use neva::types::BlobResourceContents;
    ///
    /// let contents = BlobResourceContents::new("res://logo", vec![0x89, 0x50, 0x4e, 0x47])
    ///     .with_annotations(|a| a.with_priority(0.5));
    /// assert!(contents.annotations.is_some());
    /// ```
    pub fn with_annotations<F>(mut self, config: F) -> Self
    where
        F: FnOnce(Annotations) -> Annotations,
    {
        self.annotations = Some(config(Default::default()));
        self
    }

    /// Returns the bytes of the contents.
    pub fn as_slice(&self) -> &[u8] {
        &self.blob
    }

    /// Turns this [`BlobResourceContents`] into a chunked stream of bytes
    pub fn into_stream(self) -> impl futures_util::Stream<Item = Bytes> {
        futures_util::stream::unfold(self.blob, |mut remaining_data| async move {
            if remaining_data.is_empty() {
                return None;
            }
            let chunk_size = remaining_data.len().min(CHUNK_SIZE);
            let chunk = remaining_data.split_to(chunk_size);
            Some((chunk, remaining_data))
        })
    }
}

impl EmptyResourceContents {
    /// Creates contents of the resource at `uri` with no data.
    #[inline]
    pub fn new(uri: impl Into<Uri>) -> Self {
        Self {
            uri: uri.into(),
            title: None,
            mime: None,
            annotations: None,
            meta: None,
        }
    }

    /// Sets the MIME type of the contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::resource::EmptyResourceContents;
    ///
    /// let contents = EmptyResourceContents::new("res://pending").with_mime("text/plain");
    /// assert_eq!(contents.mime.as_deref(), Some("text/plain"));
    /// ```
    #[inline]
    pub fn with_mime(mut self, mime: impl Into<String>) -> Self {
        self.mime = Some(mime.into());
        self
    }

    /// Sets a human-readable title for the contents.
    ///
    /// # Example
    /// ```
    /// use neva::types::resource::EmptyResourceContents;
    ///
    /// let contents = EmptyResourceContents::new("res://pending").with_title("Pending report");
    /// assert_eq!(contents.title.as_deref(), Some("Pending report"));
    /// ```
    #[inline]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the annotations that tell the client how to use or show the contents, configured
    /// by `config`.
    ///
    /// `config` takes empty annotations and returns them changed.
    ///
    /// # Example
    /// ```
    /// use neva::types::resource::EmptyResourceContents;
    ///
    /// let contents = EmptyResourceContents::new("res://pending")
    ///     .with_annotations(|a| a.with_priority(0.1));
    /// assert!(contents.annotations.is_some());
    /// ```
    pub fn with_annotations<F>(mut self, config: F) -> Self
    where
        F: FnOnce(Annotations) -> Annotations,
    {
        self.annotations = Some(config(Default::default()));
        self
    }
}

#[cfg(test)]
#[cfg(feature = "server")]
mod tests {
    /// Wraps the expected `contents` payload with the cacheable-result fields
    /// the default (MCP 2026-07-28) build always emits.
    fn expect(contents: &str) -> String {
        #[cfg(not(feature = "legacy-spec"))]
        return format!(
            "{},\"ttlMs\":0,\"cacheScope\":\"private\"}}",
            contents.strip_suffix('}').expect("object literal")
        );
        #[cfg(feature = "legacy-spec")]
        return contents.to_string();
    }

    use super::*;
    use futures_util::StreamExt;

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct User {
        name: String,
        age: u8,
    }

    #[test]
    fn it_creates_result_from_array_of_contents() {
        let result = ReadResourceResult::from([
            ResourceContents::new("/res1")
                .with_mime("plain/text")
                .with_text("test 1"),
            ResourceContents::new("/res1")
                .with_mime("plain/text")
                .with_text("test 1"),
        ]);

        let json = serde_json::to_string(&result).unwrap();

        assert_eq!(
            json,
            expect(
                r#"{"contents":[{"uri":"/res1","text":"test 1","mimeType":"plain/text"},{"uri":"/res1","text":"test 1","mimeType":"plain/text"}]}"#
            )
        );
    }

    #[test]
    fn it_creates_result_from_array_of_str_tuples1() {
        let result = ReadResourceResult::from([
            TextResourceContents::new("/res1", "test 1"),
            TextResourceContents::new("/res1", "test 1"),
        ]);

        let json = serde_json::to_string(&result).unwrap();

        assert_eq!(
            json,
            expect(
                r#"{"contents":[{"uri":"/res1","text":"test 1","mimeType":"text/plain"},{"uri":"/res1","text":"test 1","mimeType":"text/plain"}]}"#
            )
        );
    }

    #[test]
    fn it_creates_result_from_array_of_str_tuples2() {
        let result = ReadResourceResult::from([
            TextResourceContents::from(("/res1", "json", "test 1")),
            TextResourceContents::from(("/res1", "json", "test 1")),
        ]);

        let json = serde_json::to_string(&result).unwrap();

        assert_eq!(
            json,
            expect(
                r#"{"contents":[{"uri":"/res1","text":"test 1","mimeType":"json"},{"uri":"/res1","text":"test 1","mimeType":"json"}]}"#
            )
        );
    }

    #[test]
    fn it_creates_result_from_array_of_string_tuples1() {
        let result = ReadResourceResult::from([
            (String::from("/res1"), String::from("test 1")),
            (String::from("/res1"), String::from("test 1")),
        ]);

        let json = serde_json::to_string(&result).unwrap();

        assert_eq!(
            json,
            expect(
                r#"{"contents":[{"uri":"/res1","text":"test 1","mimeType":"text/plain"},{"uri":"/res1","text":"test 1","mimeType":"text/plain"}]}"#
            )
        );
    }

    #[test]
    fn it_creates_result_from_array_of_string_tuples2() {
        let result = ReadResourceResult::from([
            (
                String::from("/res1"),
                String::from("json"),
                String::from("test 1"),
            ),
            (
                String::from("/res1"),
                String::from("json"),
                String::from("test 1"),
            ),
        ]);

        let json = serde_json::to_string(&result).unwrap();

        assert_eq!(
            json,
            expect(
                r#"{"contents":[{"uri":"/res1","text":"test 1","mimeType":"json"},{"uri":"/res1","text":"test 1","mimeType":"json"}]}"#
            )
        );
    }

    #[test]
    fn it_creates_result_from_tuple_of_contents() {
        let content: ResourceContents = ("/res", "test").into();
        let result: ReadResourceResult = content.into();

        let json = serde_json::to_string(&result).unwrap();

        assert_eq!(
            json,
            expect(r#"{"contents":[{"uri":"/res","text":"test","mimeType":"text/plain"}]}"#)
        );
    }

    #[test]
    fn it_creates_result_from_objet_content() {
        let content = ResourceContents::new("/res").with_json(User {
            name: "John".into(),
            age: 33,
        });

        let result: ReadResourceResult = content.into();

        let json = serde_json::to_string(&result).unwrap();

        assert_eq!(
            json,
            expect(
                r#"{"contents":[{"uri":"/res","text":"{\"age\":33,\"name\":\"John\"}","mimeType":"application/json"}]}"#
            )
        );
    }

    #[test]
    fn it_tests_blob_content_serialization() {
        let blob = BlobResourceContents::new("file://hello", "hello world");

        let json = serde_json::to_string(&blob).expect("Should serialize");
        let deserialized: BlobResourceContents =
            serde_json::from_str(&json).expect("Should deserialize");

        assert_eq!(blob.blob, deserialized.blob);
        assert_eq!(blob.mime, deserialized.mime);
    }

    #[tokio::test]
    async fn it_tests_blob_content_into_stream_single_chunk() {
        // Test data that will be smaller than CHUNK_SIZE
        let test_data = "hello world";
        let blob = BlobResourceContents::new("file://hello", test_data.as_bytes());

        let stream = blob.into_stream();
        let mut stream = Box::pin(stream);
        let mut collected_data = Vec::new();

        while let Some(chunk) = stream.next().await {
            collected_data.extend_from_slice(&chunk);
        }

        let result_string = String::from_utf8(collected_data).expect("Should be valid UTF-8");
        assert_eq!(result_string, test_data);
    }

    #[tokio::test]
    async fn it_tests_blob_content_into_stream_multiple_chunks() {
        // Create data larger than CHUNK_SIZE to test chunking
        let test_data = "hello world".repeat(1000); // Much larger than 8192 bytes
        let blob = BlobResourceContents::new("file://hello", test_data.clone());

        let stream = blob.into_stream();
        let mut stream = Box::pin(stream);
        let mut collected_data = Vec::new();
        let mut chunk_count = 0;

        while let Some(chunk) = stream.next().await {
            collected_data.extend_from_slice(&chunk);
            chunk_count += 1;
        }

        let result_string = String::from_utf8(collected_data).expect("Should be valid UTF-8");
        assert_eq!(result_string, test_data);
        assert!(
            chunk_count > 1,
            "Should have multiple chunks for large data"
        );
    }

    #[tokio::test]
    async fn it_tests_blob_content_into_stream_empty() {
        let blob = BlobResourceContents::new("file://hello", Bytes::new());

        let stream = blob.into_stream();
        let mut stream = Box::pin(stream);
        let result = stream.next().await;

        assert!(result.is_none(), "Empty data should produce no chunks");
    }

    #[tokio::test]
    async fn it_tests_blob_content_into_stream_exact_chunk_size() {
        // Create data exactly CHUNK_SIZE bytes
        let test_data = "a".repeat(CHUNK_SIZE);
        let blob = BlobResourceContents::new("file://hello", test_data.clone());

        let stream = blob.into_stream();
        let mut stream = Box::pin(stream);
        let mut collected_data = Vec::new();
        let mut chunk_count = 0;

        while let Some(chunk) = stream.next().await {
            collected_data.extend_from_slice(&chunk);
            chunk_count += 1;
        }

        let result_string = String::from_utf8(collected_data).expect("Should be valid UTF-8");
        assert_eq!(result_string, test_data);
        assert_eq!(
            chunk_count, 1,
            "Exactly CHUNK_SIZE data should produce one chunk"
        );
    }

    /// `_meta` survives the `Empty -> concrete` conversions.
    ///
    /// `ResourceContents::new` starts out `Empty`, and every arm of `with_text`
    /// / `with_blob` / `with_json` carries `uri`, `mime`, `title` and
    /// `annotations` across -- but the `Empty` ones used to drop `meta`. The
    /// fluent order that reads most naturally for an MCP App,
    /// `.with_ui(..).with_text(html)`, therefore threw the app's CSP away.
    #[cfg(feature = "apps")]
    mod meta_survives_conversion {
        use super::*;
        use crate::types::UiResourceMeta;

        fn ui() -> UiResourceMeta {
            UiResourceMeta::new().with_prefers_border(true)
        }

        #[test]
        fn into_text() {
            let contents = ResourceContents::new("ui://clock/app.html")
                .with_ui(ui())
                .with_text("<!doctype html>");

            assert_eq!(contents.ui(), Some(ui()));
            assert_eq!(contents.text(), Some("<!doctype html>"));
        }

        #[test]
        fn into_blob() {
            let contents = ResourceContents::new("ui://clock/app.html")
                .with_ui(ui())
                .with_blob(vec![1u8, 2, 3]);

            assert_eq!(contents.ui(), Some(ui()));
            assert_eq!(contents.blob(), Some([1u8, 2, 3].as_slice()));
        }

        #[test]
        fn into_json() {
            let contents = ResourceContents::new("res://data")
                .with_ui(ui())
                .with_json(serde_json::json!({ "a": 1 }));

            assert_eq!(contents.ui(), Some(ui()));
        }

        #[test]
        fn either_order_gives_the_same_result() {
            let ui_first = ResourceContents::new("ui://clock/app.html")
                .with_ui(ui())
                .with_text("<!doctype html>");
            let text_first = ResourceContents::new("ui://clock/app.html")
                .with_text("<!doctype html>")
                .with_ui(ui());

            assert_eq!(
                serde_json::to_value(&ui_first).unwrap(),
                serde_json::to_value(&text_first).unwrap()
            );
        }
    }
}
