//! MCP Server middleware utilities

use crate::shared::BoxFuture;
use crate::{
    app::context::ServerRuntime,
    auth::Claims,
    types::{Message, Request, RequestId, Response, notification::Notification},
};
use std::fmt::Debug;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[cfg(feature = "di")]
use {crate::error::Error, volga_di::Container};

pub(super) mod make_fn;
pub mod wrap;

const DEFAULT_MW_CAPACITY: usize = 8;

/// The message a middleware is handling, and what it can read about it.
pub struct MwContext {
    /// Current JSON-RPC message
    pub msg: Message,

    /// Server runtime reference
    pub(super) runtime: ServerRuntime,

    /// Who sends a request's reply: see [`ReplyClaim`].
    pub(super) reply: Arc<AtomicBool>,

    /// Dependency injection container scope.
    #[cfg(feature = "di")]
    pub(super) scope: Container,
}

impl Debug for MwContext {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MwContext").field("msg", &self.msg).finish()
    }
}

/// The right to send a request's reply, so that exactly one is sent: the one
/// ready first.
///
/// The dispatcher at the end of the pipeline takes it once the handler's reply
/// is ready, and holds it while the reply goes out. The pipeline's runner
/// takes it once the pipeline returns, for what the pipeline returned. Neither
/// sends without it.
///
/// So a middleware that stops waiting for `next` -- a timeout around it, say --
/// has its own answer sent: the dispatcher it dropped never got as far. And a
/// middleware that lets the request through on a task of its own and answers
/// at once gets that answer out, while the handler's reply, when it comes,
/// finds the right taken.
///
/// Dropped before [`Self::keep`], mid-send, the right is given back. A send
/// cut short sent nothing: both transports queue on a bounded channel, whose
/// send is cancel-safe.
pub(crate) struct ReplyClaim(Option<Arc<AtomicBool>>);

impl ReplyClaim {
    /// Takes the right to send the reply, unless it is taken already.
    #[inline]
    pub(crate) fn take(reply: Arc<AtomicBool>) -> Option<Self> {
        reply
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            .then(|| Self(Some(reply)))
    }

    /// Keeps the right for good: the reply is out.
    #[inline]
    pub(crate) fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for ReplyClaim {
    #[inline]
    fn drop(&mut self) {
        if let Some(reply) = self.0.take() {
            reply.store(false, Ordering::Release);
        }
    }
}

/// A reference to the next middleware in the chain.
///
/// # Answering a request
///
/// A middleware that calls `next` hands the request on, and the reply the
/// caller gets is the one the request's handler produced: it is sent once the
/// request reaches the end of the pipeline, so a different [`Response`]
/// returned after `next` is not sent. Nor is the reply itself what `next`
/// returns: that is a placeholder carrying the request's id and a `null`
/// result.
///
/// A middleware that returns without calling `next` answers the request
/// itself: what it returns is sent to the caller, over any transport and
/// inside a batch alike. So does one that stops waiting for `next` before the
/// reply is out, a timeout around it say. Build the answer with the request's
/// id, from [`MwContext::id`]. A notification gets no reply either way.
///
/// # Examples
///
/// ```no_run
/// use neva::prelude::*;
///
/// let app = App::new().wrap_tools(|ctx: MwContext, next: Next| async move {
///     if ctx.request().is_some_and(|req| req.params.is_none()) {
///         let err = Error::new(ErrorCode::InvalidParams, "a tool call needs params");
///         return Response::error(ctx.id(), err);
///     }
///     next(ctx).await
/// });
/// ```
pub type Next = Arc<dyn Fn(MwContext) -> BoxFuture<'static, Response> + Send + Sync>;

/// Middleware function wrapper
pub(super) type Middleware =
    Arc<dyn Fn(MwContext, Next) -> BoxFuture<'static, Response> + Send + Sync>;

/// MCP middleware pipeline.
#[derive(Clone)]
pub(super) struct Middlewares {
    pub(super) pipeline: Vec<Middleware>,
}

impl MwContext {
    /// Creates a new middleware message context
    #[inline]
    pub(super) fn msg(msg: Message, runtime: ServerRuntime) -> Self {
        #[cfg(feature = "di")]
        let scope = runtime.container.create_scope();
        Self {
            msg,
            runtime,
            reply: Arc::default(),
            #[cfg(feature = "di")]
            scope,
        }
    }

    /// Returns the id of the message: the one a reply to a request has to carry.
    #[inline]
    pub fn id(&self) -> RequestId {
        self.msg.id()
    }

    /// Returns the session the message belongs to, if the transport has one.
    #[inline]
    pub fn session_id(&self) -> Option<&uuid::Uuid> {
        self.msg.session_id()
    }

    /// Returns the message if it is a request, and `None` otherwise.
    #[inline]
    pub fn request(&self) -> Option<&Request> {
        if let Message::Request(req) = &self.msg {
            Some(req)
        } else {
            None
        }
    }

    /// Returns the message if it is a request, for the middleware to change before `next`,
    /// and `None` otherwise.
    #[inline]
    pub fn request_mut(&mut self) -> Option<&mut Request> {
        if let Message::Request(req) = &mut self.msg {
            Some(req)
        } else {
            None
        }
    }

    /// Returns the message if it is a response, and `None` otherwise.
    #[inline]
    pub fn response(&self) -> Option<&Response> {
        if let Message::Response(resp) = &self.msg {
            Some(resp)
        } else {
            None
        }
    }

    /// Returns the message if it is a response, for the middleware to change before `next`,
    /// and `None` otherwise.
    #[inline]
    pub fn response_mut(&mut self) -> Option<&mut Response> {
        if let Message::Response(resp) = &mut self.msg {
            Some(resp)
        } else {
            None
        }
    }

    /// Returns the message if it is a notification, and `None` otherwise.
    #[inline]
    pub fn notification(&self) -> Option<&Notification> {
        if let Message::Notification(notify) = &self.msg {
            Some(notify)
        } else {
            None
        }
    }

    /// Returns the message if it is a notification, for the middleware to change before
    /// `next`, and `None` otherwise.
    #[inline]
    pub fn notification_mut(&mut self) -> Option<&mut Notification> {
        if let Message::Notification(notify) = &mut self.msg {
            Some(notify)
        } else {
            None
        }
    }

    /// Returns the claims of the caller's access token, when the message is a [`Request`]
    /// from an authenticated caller.
    ///
    /// The same claims a handler reads with `Context::claims`, and `None` in
    /// the same cases: a server without bearer auth, or one built without an
    /// HTTP transport.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_tools(|ctx, next| async move {
    ///     let client = ctx.claims().and_then(|c| c.client_id()).unwrap_or("-");
    ///     eprintln!("tool call by client {client}");
    ///     next(ctx).await
    /// });
    /// ```
    #[inline]
    pub fn claims(&self) -> Option<&dyn Claims> {
        #[cfg(feature = "http-server")]
        {
            self.request()?.claims.as_deref()
        }
        #[cfg(not(feature = "http-server"))]
        {
            None
        }
    }

    /// Returns a clone of the service `T` registered on the [`App`](crate::App), from this
    /// message's DI scope.
    ///
    /// A `T` that is not `Clone` is taken with [`resolve_shared`](Self::resolve_shared).
    ///
    /// # Errors
    /// if `T` is not registered or cannot be built.
    #[inline]
    #[cfg(feature = "di")]
    pub fn resolve<T: Send + Sync + Clone + 'static>(&self) -> Result<T, Error> {
        self.scope.resolve::<T>().map_err(Into::into)
    }

    /// Returns the service `T` registered on the [`App`](crate::App), from this message's DI
    /// scope, shared through an [`Arc`].
    ///
    /// # Errors
    /// if `T` is not registered or cannot be built.
    #[inline]
    #[cfg(feature = "di")]
    pub fn resolve_shared<T: Send + Sync + 'static>(&self) -> Result<Arc<T>, Error> {
        self.scope.resolve_shared::<T>().map_err(Into::into)
    }
}

impl Middlewares {
    /// Initializes a new middleware pipeline
    pub(super) fn new() -> Self {
        Self {
            pipeline: Vec::with_capacity(DEFAULT_MW_CAPACITY),
        }
    }

    /// Adds middleware function to the pipeline
    #[inline]
    pub(super) fn add(&mut self, middleware: Middleware) {
        self.pipeline.push(middleware);
    }

    /// Adds a middleware at the front of the pipeline, making it the outermost
    /// layer so its wrapping (e.g. the request tracing span) covers every
    /// already-registered user middleware.
    #[inline]
    #[cfg(feature = "tracing")]
    pub(super) fn add_front(&mut self, middleware: Middleware) {
        self.pipeline.insert(0, middleware);
    }

    /// Composes middlewares into a "Linked List" and returns head
    pub(super) fn compose(&self) -> Option<Next> {
        if self.pipeline.is_empty() {
            return None;
        }

        let request_handler = self.pipeline.last().unwrap().clone();
        let mut next: Next = {
            let dummy: Next = Arc::new(|ctx| Box::pin(async move { Response::empty(ctx.id()) }));
            Arc::new(move |ctx| request_handler(ctx, dummy.clone()))
        };

        for mw in self.pipeline.iter().rev().skip(1) {
            let current_mw: Middleware = mw.clone();
            let prev_next: Next = next.clone();
            next = Arc::new(move |ctx| current_mw(ctx, prev_next.clone()));
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_claimed_once() {
        let reply = Arc::<AtomicBool>::default();

        let claim = ReplyClaim::take(reply.clone()).expect("unclaimed");
        assert!(ReplyClaim::take(reply.clone()).is_none());

        claim.keep();
        assert!(
            ReplyClaim::take(reply).is_none(),
            "a kept claim stays taken"
        );
    }

    #[test]
    fn a_claim_dropped_before_its_reply_is_out_is_given_back() {
        let reply = Arc::<AtomicBool>::default();

        drop(ReplyClaim::take(reply.clone()).expect("unclaimed"));

        assert!(ReplyClaim::take(reply).is_some());
    }
}
