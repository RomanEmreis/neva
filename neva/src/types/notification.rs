//! Utilities for Notifications

use crate::types::{JSONRPC_VERSION, Message, RequestId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

// `notifications/message` (and its `LoggingLevel`/`LogMessage` payload) is kept
// under MCP 2026-07-28 as a deprecated, request-scoped notification. Only the
// `logging/setLevel` handshake (`SetLevelRequestParams`) is removed under MCP 2026-07-28.
#[cfg(feature = "legacy-spec")]
pub use log_message::SetLevelRequestParams;
pub use log_message::{LogMessage, LoggingLevel};

#[cfg(feature = "server")]
use crate::app::handler::RequestParams;

pub use progress::ProgressNotification;

#[cfg(feature = "tracing")]
pub use formatter::NotificationFormatter;

#[cfg(feature = "tracing")]
pub mod fmt;
#[cfg(feature = "tracing")]
mod formatter;
mod log_message;
mod progress;
#[cfg(all(
    not(feature = "legacy-spec"),
    any(feature = "tracing", feature = "http-server")
))]
pub(crate) mod sink;

/// The JSON-RPC method names of notifications.
pub mod commands {
    /// Notification name that indicates that the notifications have initialized.
    pub const INITIALIZED: &str = "notifications/initialized";

    /// Notification name that indicates that notifications have been canceled.
    pub const CANCELLED: &str = "notifications/cancelled";

    /// Notification name that indicates that a new log message has been received.
    pub const MESSAGE: &str = "notifications/message";

    /// Notification name that indicates that a progress notification has been received.
    pub const PROGRESS: &str = "notifications/progress";

    /// Notification name that indicates that a log message has been received on stderr.
    pub const STDERR: &str = "notifications/stderr";

    /// Command name that sets the log level.
    #[cfg(feature = "legacy-spec")]
    pub const SET_LOG_LEVEL: &str = "logging/setLevel";
}

/// A notification which does not expect a response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    /// JSON-RPC protocol version.
    ///
    /// > Note: always 2.0.
    pub jsonrpc: String,

    /// Name of the notification method.
    pub method: String,

    /// Optional parameters for the notifications.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,

    /// Current MCP Session ID
    #[serde(skip)]
    pub session_id: Option<uuid::Uuid>,
}

/// This notification can be sent by either side to indicate that it is cancelling
/// a previously-issued request.
///
/// The request **SHOULD** still be in-flight, but due to communication latency,
/// it is always possible that this notification **MAY** arrive after the request has already finished.
///
/// This notification indicates that the result will be unused,
/// so any associated processing **SHOULD** cease.
///
/// A client **MUST NOT** attempt to cancel its `initialize` request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelledNotificationParams {
    /// The ID of the request to cancel.
    ///
    /// This **MUST** correspond to the ID of a request previously issued in the same direction.
    #[serde(rename = "requestId")]
    pub request_id: RequestId,

    /// An optional string describing the reason for the cancellation.
    /// This **MAY** be logged or presented to the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl From<Notification> for Message {
    #[inline]
    fn from(notification: Notification) -> Self {
        Self::Notification(notification)
    }
}

#[cfg(feature = "server")]
impl RequestParams for CancelledNotificationParams {}

impl Notification {
    /// `notifications/cancelled` for request `id`, saying why.
    #[cfg(any(
        feature = "client",
        all(feature = "http-server", not(feature = "legacy-spec"))
    ))]
    pub(crate) fn cancelled(id: &RequestId, reason: &str) -> Self {
        let params = CancelledNotificationParams {
            request_id: id.clone(),
            reason: Some(reason.into()),
        };
        Self::new(commands::CANCELLED, serde_json::to_value(params).ok())
    }

    /// Creates a notification for `method` with `params`.
    #[inline]
    pub fn new(method: &str, params: Option<serde_json::Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.into(),
            session_id: None,
            method: method.into(),
            params,
        }
    }

    /// Returns the full id (session_id?/"(no_id)")
    pub fn full_id(&self) -> RequestId {
        let id = RequestId::default();
        if let Some(session_id) = self.session_id {
            id.concat(RequestId::Uuid(session_id))
        } else {
            id
        }
    }

    /// Parses [`Notification`] params into specified type
    #[inline]
    pub fn params<T: DeserializeOwned>(&self) -> Option<T> {
        match self.params {
            Some(ref params) => T::deserialize(params).ok(),
            None => None,
        }
    }

    /// Writes the [`Notification`] to `tracing`: a log message at its own
    /// level, stderr output as an error, progress as a debug event.
    ///
    /// # Examples
    /// ```
    /// use neva::types::notification::Notification;
    ///
    /// let progress = Notification::new(
    ///     "notifications/progress",
    ///     Some(serde_json::json!({ "progressToken": 1, "progress": 50, "total": 100 })),
    /// );
    /// progress.write();
    /// ```
    #[inline]
    #[cfg(feature = "tracing")]
    pub fn write(self) {
        let Some(params) = self.params else {
            return;
        };
        match self.method.as_str() {
            commands::STDERR => Self::write_err_internal(params),
            commands::PROGRESS => Self::write_progress(params),
            _ => match serde_json::from_value::<LogMessage>(params) {
                Ok(log) => log.write(),
                Err(err) => tracing::error!(logger = "neva", "{}", err),
            },
        }
    }

    /// Returns `true` is the [`Notification`] received with method `notifications/stderr`
    #[inline]
    pub fn is_stderr(&self) -> bool {
        self.method.as_str() == commands::STDERR
    }

    /// Writes the [`Notification`] as an error-level log entry.
    #[inline]
    #[cfg(feature = "tracing")]
    pub fn write_err(self) {
        if let Some(params) = self.params {
            Self::write_err_internal(params)
        }
    }

    /// Serializes the [`Notification`] to JSON string
    pub fn to_json(self) -> String {
        serde_json::to_string(&self).unwrap()
    }

    #[inline]
    #[cfg(feature = "tracing")]
    fn write_err_internal(params: serde_json::Value) {
        let err = params.get("content").unwrap_or(&params);
        tracing::error!("{}", err);
    }

    #[cfg(feature = "tracing")]
    fn write_progress(params: serde_json::Value) {
        match serde_json::from_value::<ProgressNotification>(params) {
            Ok(progress) => tracing::debug!(
                progress_token = %progress.progress_token,
                progress = progress.progress,
                total = progress.total,
                "progress"
            ),
            Err(err) => tracing::error!(logger = "neva", "{}", err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn it_creates_new_notification() {
        let notification = Notification::new("test", Some(json!({ "param": "value" })));

        assert_eq!(notification.jsonrpc, "2.0");
        assert_eq!(notification.method, "test");

        let params_json = serde_json::to_string(&notification.params.unwrap()).unwrap();

        assert_eq!(params_json, r#"{"param":"value"}"#);
    }

    /// The events `emit` raises, each as its level and its fields.
    #[cfg(feature = "tracing")]
    fn events(emit: impl FnOnce()) -> Vec<(tracing::Level, String)> {
        use std::sync::{Arc, Mutex};
        use tracing_subscriber::prelude::*;

        struct Fields(String);

        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{}={value:?} ", field.name()));
            }
        }

        struct Events(Arc<Mutex<Vec<(tracing::Level, String)>>>);

        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Events {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                let mut fields = Fields(String::new());
                event.record(&mut fields);
                self.0
                    .lock()
                    .expect("not poisoned")
                    .push((*event.metadata().level(), fields.0));
            }
        }

        let out = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::registry().with(Events(out.clone()));
        tracing::subscriber::with_default(subscriber, emit);
        out.lock().expect("not poisoned").clone()
    }

    /// A progress notification was read as a log message, and every one was
    /// written as an error about its missing `level`.
    #[test]
    #[cfg(feature = "tracing")]
    fn a_progress_notification_is_written_as_progress() {
        let progress = Notification::new(
            commands::PROGRESS,
            Some(json!({ "progressToken": "t", "progress": 50, "total": 100 })),
        );

        let written = events(|| progress.write());

        assert_eq!(written.len(), 1, "got: {written:?}");
        let (level, fields) = &written[0];
        assert_eq!(*level, tracing::Level::DEBUG, "got: {fields}");
        for field in ["progress_token=t", "progress=50.0", "total=100.0"] {
            assert!(fields.contains(field), "{field} missing from: {fields}");
        }
    }

    /// A log message is still written at its own level.
    #[test]
    #[cfg(feature = "tracing")]
    fn a_log_message_is_written_at_its_level() {
        let message = Notification::new(
            commands::MESSAGE,
            Some(json!({ "level": "warning", "data": "careful" })),
        );

        let written = events(|| message.write());

        assert_eq!(written.len(), 1, "got: {written:?}");
        assert_eq!(written[0].0, tracing::Level::WARN);
    }
}
