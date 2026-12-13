//! Protocol extensions (MCP 2026-07-28).
//!
//! MCP 2026-07-28 reclassifies several former core features (starting with Tasks) as
//! *extensions*: each is identified by a reverse-DNS id, advertises a
//! capability value under `capabilities.extensions[id]`, and brings its own
//! request handlers. This module defines the [`Extension`] trait that wires
//! such a feature into an [`App`]; concrete extensions live in submodules
//! (e.g. the built-in `TasksExtension`, under the `tasks` feature).

use super::App;

#[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
mod apps;
#[cfg(feature = "tasks")]
mod tasks;

#[cfg(all(feature = "apps", not(feature = "legacy-spec")))]
pub use apps::{AppsExtension, UiResource};
#[cfg(feature = "tasks")]
pub use tasks::TasksExtension;

/// A protocol extension (MCP 2026-07-28).
///
/// An extension contributes a capability value (surfaced in `server/discover`
/// under `capabilities.extensions`) and registers its request handlers.
/// Register one with [`App::with_extension`].
///
/// # Example
///
/// ```no_run
/// use neva::App;
/// use neva::app::extension::Extension;
///
/// struct Ping;
///
/// impl Extension for Ping {
///     fn id(&self) -> &'static str { "com.example/ping" }
///     fn capability(&self) -> serde_json::Value { serde_json::json!({}) }
///     fn register(self, app: &mut App) {
///         app.map_handler("com.example/ping", || async { "pong" });
///     }
/// }
///
/// let app = App::new().with_extension(Ping);
/// ```
pub trait Extension {
    /// Reverse-DNS identifier, e.g. `io.modelcontextprotocol/tasks`.
    fn id(&self) -> &'static str;

    /// The capability value advertised under `capabilities.extensions[id]`.
    fn capability(&self) -> serde_json::Value;

    /// Registers this extension's request handlers into `app`.
    fn register(self, app: &mut App);
}
