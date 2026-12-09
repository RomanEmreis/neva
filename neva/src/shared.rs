//! Shared utilities for server and client

#[cfg(any(feature = "server", feature = "client"))]
use tokio_util::sync::CancellationToken;

#[cfg(feature = "server")]
pub(crate) use diagnostics::diagnostic;
#[cfg(feature = "tracing")]
pub(crate) use message_registry::MessageRegistry;
// The server holds the guards it takes without naming them.
#[cfg(feature = "client")]
pub(crate) use requests_queue::QueuedRequestGuard;
#[cfg(any(feature = "server", feature = "client"))]
pub(crate) use requests_queue::RequestQueue;
#[cfg(feature = "http-server")]
pub(crate) use sse_session_registry::{SseSessionRegistry, StreamSlot};
// Only the tests that pin the cap's behavior name it outside its module.
#[cfg(all(test, feature = "http-server"))]
pub(crate) use sse_session_registry::MAX_STREAMS_PER_SESSION;
#[cfg(all(feature = "tasks", feature = "server"))]
pub(crate) use task_tracker::TaskHandle;
// The tracker backs the server's task substrate; a client only holds one to
// host tasks for legacy server->client requests.
#[cfg(all(
    feature = "tasks",
    any(feature = "server", all(feature = "client", feature = "legacy-spec"))
))]
pub(crate) use task_tracker::TaskTracker;

pub(crate) use arc_slice::ArcSlice;
pub(crate) use arc_str::ArcStr;
pub(crate) use memchr::MemChr;

pub use either::Either;
#[cfg(any(feature = "server", feature = "client"))]
pub use handler::{BlockingCall, BlockingFn, blocking, marker};
pub use into_args::IntoArgs;
pub use one_or_many::OneOrMany;
#[cfg(feature = "tasks")]
pub use task_api::{TaskApi, wait_to_completion};

mod arc_slice;
mod arc_str;
#[cfg(feature = "server")]
pub(crate) mod diagnostics;
mod either;
#[cfg(any(feature = "server", feature = "client"))]
mod handler;
mod into_args;
mod memchr;
#[cfg(feature = "tracing")]
mod message_registry;
#[cfg(feature = "http-client")]
pub mod mt;
mod one_or_many;
// `x-mcp-header` is an obligation on both ends of the Streamable HTTP
// transport: the client mirrors annotated arguments into headers, and the
// server checks that what arrived in the headers is what the body actually
// carries. Clients on other transports may ignore the annotations entirely.
#[cfg(all(
    any(feature = "http-client", feature = "http-server"),
    not(feature = "legacy-spec")
))]
pub(crate) mod param_headers;
#[cfg(any(feature = "server", feature = "client"))]
mod requests_queue;
#[cfg(feature = "http-server")]
mod sse_session_registry;
#[cfg(feature = "tasks")]
mod task_api;
#[cfg(all(
    feature = "tasks",
    any(feature = "server", all(feature = "client", feature = "legacy-spec"))
))]
mod task_tracker;

/// The future neva's `dyn` boundaries speak -- a boxed, `Send` future
/// borrowing for `'a`.
///
/// A trait method returning `impl Future` cannot be made into a trait object,
/// and neva holds several caller-supplied traits behind `Arc<dyn ..>`: the
/// MRTR `RequestStateStore`, the client's `AuthorizationHandler` and
/// `AssertionProvider`, the server's `NotificationBus`. Each is written with
/// plain `async fn`s and boxed onto an internal bridge, so this alias is where
/// that boxing lands rather than something an implementation ever writes.
///
/// What does name it is the middleware pipeline, whose `Next` is a `dyn Fn`
/// returning one. Owning the alias here means naming it needs no `futures`
/// dependency of your own -- and no version of it kept in lockstep with
/// neva's.
///
/// It is a plain alias for `Pin<Box<dyn Future<Output = T> + Send + 'a>>`
/// (identical to `futures_util::future::BoxFuture`), so `Box::pin(async { ... })`
/// is all it takes to produce one.
///
/// # Example
/// ```
/// use neva::shared::BoxFuture;
///
/// trait Greeter {
///     fn greet(&self) -> BoxFuture<'_, String>;
/// }
///
/// struct English;
///
/// impl Greeter for English {
///     fn greet(&self) -> BoxFuture<'_, String> {
///         Box::pin(async { "hello".into() })
///     }
/// }
/// ```
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The boxed counterpart of [`BoxFuture`] for a sequence of values, used
/// internally where a stream has to cross a `dyn` boundary.
///
/// Not part of any public trait signature -- implementors of
/// [`NotificationBus`](crate::app::notification_bus::NotificationBus) return
/// `impl Stream` and never name this.
#[cfg(all(feature = "server", not(feature = "legacy-spec")))]
pub(crate) type BoxStream<'a, T> =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = T> + Send + 'a>>;

/// The asynchronous sequence trait, re-exported so implementing a neva trait
/// that returns one needs no `futures` dependency of your own -- and no version
/// of it kept in lockstep with neva's.
///
/// This is `futures_core::Stream`, the same trait `futures`, `tokio-stream` and
/// `async-stream` all speak, so a stream built with any of them satisfies it.
///
/// # Example
/// ```
/// use neva::shared::Stream;
///
/// fn count() -> impl Stream<Item = u64> + Send {
///     futures_util::stream::iter(0..3)
/// }
/// ```
pub use futures_util::Stream;

/// Cancels `token` on Ctrl+C or SIGTERM, from a task of its own.
///
/// The task ends when `token` is cancelled another way, or when the returned
/// handle aborts it: `App::run` does when it returns, so the watcher does not
/// outlive a server its transport ended (#178).
#[inline]
#[cfg(any(feature = "server", feature = "client"))]
pub(crate) fn wait_for_shutdown_signal(token: CancellationToken) -> tokio::task::AbortHandle {
    tokio::spawn(async move {
        let signal = tokio::select! {
            // Stopped another way -- a `ShutdownHandle`, a disconnect -- so
            // there is nothing left for a signal to stop, and a watcher kept
            // waiting would outlive what it watched (#178).
            _ = token.cancelled() => return,
            signal = wait_for_shutdown_signal_impl() => signal,
        };
        match signal {
            // A shutdown signal actually arrived -- cancel the transport.
            Ok(_) => token.cancel(),
            // Failing to *register* the handler (e.g. a sandboxed
            // environment restricting signal APIs) must not tear the
            // transport down -- the watcher simply exits and process
            // lifecycle stays with whatever launched it.
            #[cfg(feature = "tracing")]
            Err(err) => tracing::error!(
                logger = "neva",
                "Unable to listen for shutdown signal: {}",
                err
            ),
            #[cfg(not(feature = "tracing"))]
            Err(_) => (),
        }
    })
    .abort_handle()
}

#[inline]
#[cfg(any(feature = "server", feature = "client"))]
async fn wait_for_shutdown_signal_impl() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal as unix_signal};

        let mut terminate = unix_signal(SignalKind::terminate())?;

        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }

    #[cfg(not(unix))]
    {
        #[cfg(windows)]
        {
            use tokio::signal::windows;

            let mut ctrl_break = windows::ctrl_break()?;
            let mut ctrl_close = windows::ctrl_close()?;
            let mut ctrl_shutdown = windows::ctrl_shutdown()?;

            tokio::select! {
                result = tokio::signal::ctrl_c() => result,
                _ = ctrl_break.recv() => Ok(()),
                _ = ctrl_close.recv() => Ok(()),
                _ = ctrl_shutdown.recv() => Ok(()),
            }
        }

        #[cfg(not(windows))]
        {
            tokio::signal::ctrl_c().await
        }
    }
}

/// Which protocol generation the connected peer speaks -- the runtime
/// switch behind the dual-mode client (issue #84).
///
/// An 2026-07-28 client starts in 2026-07-28 mode (`server/discover`, stateless,
/// MRTR) and flips to legacy exactly once, in `Client::connect`'s
/// fallback, before any other traffic -- so nothing races the switch.
/// The legacy build has no switch: it is legacy by construction.
///
/// Cheap to clone; all clones observe the same flip.
#[cfg(all(feature = "client", not(feature = "legacy-spec")))]
#[derive(Clone, Debug, Default)]
pub(crate) struct PeerMode(std::sync::Arc<std::sync::atomic::AtomicBool>);

#[cfg(all(feature = "client", not(feature = "legacy-spec")))]
impl PeerMode {
    /// Marks the peer as a legacy (legacy) server.
    pub(crate) fn set_legacy(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether the peer speaks the legacy (legacy) protocol.
    pub(crate) fn is_legacy(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// MRTR-eligible client requests (the only ones that may receive an
/// `InputRequiredResult`).
#[cfg(all(
    not(feature = "legacy-spec"),
    any(feature = "server", feature = "client")
))]
pub(crate) fn is_mrtr_method(method: &str) -> bool {
    matches!(
        method,
        crate::types::tool::commands::CALL
            | crate::types::prompt::commands::GET
            | crate::types::resource::commands::READ
    )
}

#[cfg(test)]
mod box_future_tests {
    use super::BoxFuture;

    /// The alias must stay *the same type* as `futures_util`'s, not merely
    /// a similar one: downstream code that already spells out
    /// `futures_util::future::BoxFuture` in its trait impls keeps compiling,
    /// so adopting neva's own alias is not a breaking change. Passing a
    /// value of one type where the other is expected only compiles if they
    /// are identical.
    #[test]
    fn it_is_the_same_type_as_the_futures_util_alias() {
        fn ours<'a, T: 'a>(fut: futures_util::future::BoxFuture<'a, T>) -> BoxFuture<'a, T> {
            fut
        }
        fn theirs<'a, T: 'a>(fut: BoxFuture<'a, T>) -> futures_util::future::BoxFuture<'a, T> {
            fut
        }

        let fut: BoxFuture<'_, u8> = Box::pin(async { 42 });
        let fut = theirs(fut);
        let mut fut = ours(fut);

        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        assert_eq!(
            fut.as_mut().poll(&mut cx),
            std::task::Poll::Ready(42),
            "the boxed future must still drive to completion"
        );
    }
}
