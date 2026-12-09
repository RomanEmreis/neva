//! Request handling utilities

use crate::client::notification_handler::NotificationsHandler;
use crate::types::sampling::SamplingHandler;
use crate::types::{Root, root::ListRootsResult};
use crate::{
    client::options::McpOptions,
    error::{Error, ErrorCode},
    shared::{QueuedRequestGuard, RequestQueue},
    transport::{
        Receiver, Sender, Transport, TransportProto, TransportProtoReceiver, TransportProtoSender,
    },
    types::{
        IntoResponse, Message, MessageBatch, MessageEnvelope, Request, RequestId, Response,
        elicitation::ElicitationHandler, notification::Notification,
    },
};
use std::sync::Arc;
use std::{
    sync::atomic::{AtomicI64, Ordering},
    time::Duration,
};
use tokio::sync::RwLock;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
use crate::{
    shared::TaskTracker,
    types::{CreateMessageRequestParams, CreateTaskResult, ElicitRequestParams, Task},
};
// The client hosts tasks only for server->client task-augmented requests, and
// MCP 2026-07-28 has no server->client requests at all.
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
use crate::types::{
    CancelTaskRequestParams, GetTaskPayloadRequestParams, GetTaskRequestParams,
    ListTasksRequestParams, ListTasksResult, Pagination,
};

#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
const DEFAULT_PAGE_SIZE: usize = 10;

struct Roots {
    /// Cached list of [`Root`]
    inner: Arc<RwLock<Vec<Root>>>,

    /// Notifier for Roots cache updates
    sender: Option<tokio::sync::mpsc::Sender<Vec<Root>>>,
}

pub(super) struct RequestHandler {
    /// Request counter
    counter: AtomicI64,

    /// Request timeout
    timeout: Duration,

    /// The transport's cancellation token: pending awaits abort as soon
    /// as the transport dies or a shutdown signal cancels it, instead of
    /// sitting out the full request timeout.
    token: CancellationToken,

    /// Pending requests
    pending: RequestQueue,

    /// Current transport sender handle
    sender: TransportProtoSender,

    /// Cached list of [`Root`]
    roots: Roots,

    /// Represents a handler function that runs when received a "sampling/createMessage" request
    sampling_handler: Option<SamplingHandler>,

    /// Represents a handler function that runs when received an "elicitation/create" request
    elicitation_handler: Option<ElicitationHandler>,

    /// Represents a hash map of notification handlers
    notification_handler: Arc<NotificationsHandler>,

    /// Task tracker for client-hosted tasks (legacy server->client requests).
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    tasks: Arc<TaskTracker>,

    /// Which protocol generation the peer speaks (issue #84) -- shared with
    /// [`Client`](crate::client::Client), so the dual-mode fallback's flip
    /// is observed by the receive loop.
    #[cfg(not(feature = "legacy-spec"))]
    peer_mode: crate::shared::PeerMode,

    /// Callers waiting for a `subscriptions/listen` acknowledgment.
    #[cfg(not(feature = "legacy-spec"))]
    ack_waiters: crate::client::subscription::AckWaiters,

    /// What each live subscription is allowed to deliver.
    #[cfg(not(feature = "legacy-spec"))]
    subscription_filters: crate::client::subscription::SubscriptionStates,
}

impl Roots {
    fn new(options: &McpOptions, notifications_sender: &TransportProtoSender) -> Self {
        let mut roots = Self {
            inner: Arc::new(RwLock::new(options.roots())),
            sender: None,
        };

        if options
            .roots_capability()
            .is_some_and(|roots| roots.list_changed)
        {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<Root>>(1);
            roots.sender = Some(tx);

            let roots = roots.inner.clone();
            let sender = notifications_sender.clone();
            // `notifications/roots/list_changed` is removed in MCP 2026-07-28:
            // the server reads roots on the MRTR loop, so a change is simply
            // picked up on the next ask. A peer reached through the dual-mode
            // fallback speaks the legacy protocol, though, and negotiated
            // `roots.listChanged` on it -- so whether to push is a property of
            // the handshake outcome, not of how this build was compiled.
            #[cfg(not(feature = "legacy-spec"))]
            let peer_mode = options.peer_mode.clone();
            tokio::spawn(async move {
                while let Some(new_roots) = rx.recv().await {
                    let mut current_roots = roots.write().await;
                    *current_roots = new_roots;

                    #[cfg(not(feature = "legacy-spec"))]
                    if !peer_mode.is_legacy() {
                        continue;
                    }

                    let changed =
                        Notification::new(crate::types::root::commands::LIST_CHANGED, None);
                    if let Err(_err) = sender.send(changed.into()).await {
                        #[cfg(feature = "tracing")]
                        tracing::error!("Error sending notification: {:?}", _err);
                    }
                }
            });
        }

        roots
    }

    fn update(&mut self, roots: Vec<Root>) {
        match self.sender.as_mut() {
            None => (),
            Some(sender) => {
                _ = sender
                    .try_send(roots)
                    .map_err(|err| Error::new(ErrorCode::InternalError, err))
            }
        }
    }
}

/// Tells the server it may stop on a request this client no longer waits for:
/// one that timed out, or whose call was dropped. MCP asks for it on a
/// timeout, and a dropped call is waiting even less. Over stdio, and to a
/// legacy peer, that is `notifications/cancelled`; the HTTP transport turns it
/// into closing the request's stream, which is how MCP 2026-07-28 cancels
/// there.
///
/// Armed only once the request is out, since a cancel may only name a
/// request that was issued, and disarmed by an answer or a closed connection.
/// A batch's requests have one each, so the ones still unanswered when the
/// caller gives up are cancelled.
pub(super) struct Abandon {
    armed: Option<(RequestId, TransportProtoSender)>,
    reason: &'static str,
}

impl Abandon {
    pub(super) fn new(armed: Option<(RequestId, TransportProtoSender)>) -> Self {
        Self {
            armed,
            reason: "the caller stopped waiting for the answer",
        }
    }

    /// The answer came, or nothing can carry a cancel any more.
    pub(super) fn disarm(&mut self) {
        self.armed = None;
    }

    pub(super) fn timed_out(&mut self) {
        self.reason = "the request timed out";
    }
}

impl Drop for Abandon {
    fn drop(&mut self) {
        let Some((id, sender)) = self.armed.take() else {
            return;
        };
        // Sending waits on the transport, which a drop cannot. One outside a
        // runtime has no transport left to tell anyway.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cancel = Notification::cancelled(&id, self.reason);
        runtime.spawn(async move {
            let _ = sender.send(cancel.into()).await;
        });
    }
}

impl RequestHandler {
    /// Creates a new [`RequestHandler`]
    ///
    /// `notification_handler` is passed in, not read from `options` like the
    /// other handlers: it has to be the map `Client::subscribe` writes to, which
    /// `connect` creates and keeps in the options.
    pub(super) fn new(
        transport: TransportProto,
        options: &McpOptions,
        notification_handler: Arc<NotificationsHandler>,
        token: CancellationToken,
    ) -> Self {
        let (tx, rx) = transport.split();

        let handler = Self {
            roots: Roots::new(options, &tx),
            counter: AtomicI64::new(1),
            pending: RequestQueue::new(),
            sender: tx,
            timeout: options.timeout,
            token,
            sampling_handler: options.sampling_handler.clone(),
            elicitation_handler: options.elicitation_handler.clone(),
            notification_handler,
            #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
            tasks: Arc::new(TaskTracker::new()),
            #[cfg(not(feature = "legacy-spec"))]
            peer_mode: options.peer_mode.clone(),
            #[cfg(not(feature = "legacy-spec"))]
            ack_waiters: Default::default(),
            #[cfg(not(feature = "legacy-spec"))]
            subscription_filters: Default::default(),
        };

        handler.start(rx)
    }

    /// Returns the next [`RequestId`]
    #[inline]
    pub(super) fn next_id(&self) -> RequestId {
        let id = self.counter.fetch_add(1, Ordering::Relaxed);
        RequestId::Number(id)
    }

    /// Returns a reference to the pending request queue
    ///
    /// Only the tests look: every send releases its own slot through a guard.
    #[inline]
    #[cfg(all(
        test,
        feature = "http-client",
        any(feature = "http-server-volga", not(feature = "legacy-spec"))
    ))]
    pub(super) fn pending(&self) -> &RequestQueue {
        &self.pending
    }

    /// Returns the request timeout duration
    #[inline]
    pub(super) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Returns the transport's cancellation token
    #[inline]
    pub(super) fn cancellation(&self) -> CancellationToken {
        self.token.clone()
    }

    /// Sends a request to MCP server
    #[inline]
    pub(super) async fn send_request(&self, request: Request) -> Result<Response, Error> {
        let id = request.id();
        // A client MUST NOT cancel its `initialize`.
        let cancellable = request.method != crate::commands::INIT;
        // Every way out releases the slot, the caller dropping this future
        // included.
        let (receiver, _slot) = self.pending.push_guarded(&id);
        self.sender.send(request.into()).await?;
        // And every way out without an answer, now that the request is out,
        // tells the server it may stop.
        let mut abandon = Abandon::new(cancellable.then(|| (id.clone(), self.sender.clone())));

        tokio::select! {
            biased;
            // The transport died (or a shutdown signal cancelled it) --
            // no response is coming; fail now rather than after the
            // full request timeout.
            _ = self.token.cancelled() => {
                abandon.disarm();
                Err(Error::new(ErrorCode::InternalError, "Connection closed"))
            }
            result = timeout(self.timeout, receiver) => match result {
                Ok(Ok(resp)) => {
                    abandon.disarm();
                    Ok(resp)
                }
                Err(_) => {
                    abandon.timed_out();
                    Err(Error::new(ErrorCode::Timeout, "Request timed out"))
                }
                Ok(Err(_)) => {
                    abandon.disarm();
                    Err(Error::new(
                        ErrorCode::InternalError,
                        "Response channel closed",
                    ))
                }
            }
        }
    }

    /// Sends a `subscriptions/listen` request and returns the slot its final
    /// response will arrive in.
    ///
    /// Unlike [`Self::send_request`] this does not await the reply, and holds
    /// its wait to no timeout: a subscription is answered only when it ends,
    /// which may be hours later.
    #[cfg(not(feature = "legacy-spec"))]
    pub(super) async fn send_listen(
        &self,
        request: Request,
    ) -> Result<tokio::sync::oneshot::Receiver<Response>, Error> {
        let id = request.id();
        let receiver = self.pending.push(&id);
        if let Err(err) = self.sender.send(request.into()).await {
            let _ = self.pending.pop(&id);
            return Err(err);
        }
        Ok(receiver)
    }

    /// Registers interest in the acknowledgment of the subscription `id`.
    ///
    /// Must be called *before* the `subscriptions/listen` request goes out --
    /// the acknowledgment is the first message the server sends back, and the
    /// receive loop drops one it has no waiter for.
    #[cfg(not(feature = "legacy-spec"))]
    pub(super) fn watch_ack(
        &self,
        id: &RequestId,
        requested: &crate::types::SubscriptionFilter,
    ) -> tokio::sync::oneshot::Receiver<crate::types::SubscriptionFilter> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.ack_waiters.insert(id.clone(), tx);
        // Recorded before the request goes out, and recorded as *pending*: the
        // acknowledgment is required to be the first message on the stream, so
        // anything tagged with this id that arrives ahead of it is delivered by
        // a subscription that does not exist yet -- and may never, if the peer
        // rejects the listen or simply never answers. The requested filter
        // rides along because the acknowledgment narrows it rather than
        // replacing it.
        self.subscription_filters.insert(
            id.clone(),
            crate::client::subscription::SubscriptionState::Pending(requested.clone()),
        );

        rx
    }

    /// Everything a [`Subscription`] needs to release its own bookkeeping once
    /// its stream is over.
    ///
    /// [`Subscription`]: crate::client::Subscription
    #[cfg(not(feature = "legacy-spec"))]
    pub(super) fn subscription_release(&self) -> crate::client::subscription::SubscriptionRelease {
        crate::client::subscription::SubscriptionRelease::new(
            self.pending.clone(),
            self.ack_waiters.clone(),
            self.subscription_filters.clone(),
        )
    }

    /// Returns a handle on the transport sender, so a [`Subscription`] or an
    /// abandoned batch request can cancel itself without borrowing the client.
    ///
    /// [`Subscription`]: crate::client::Subscription
    #[inline]
    pub(super) fn sender(&self) -> TransportProtoSender {
        self.sender.clone()
    }

    /// Sends a batch of messages to the MCP server.
    ///
    /// Registers all [`Request`] IDs in the pending queue upfront, sends
    /// `Message::Batch` in a single transport write, and returns a receiver
    /// per request (in input order). [`MessageEnvelope::Notification`] items
    /// are included in the wire payload but produce no receiver slot.
    ///
    /// > **Note:** under MCP 2026-07-28, per-request client metadata
    /// > (`clientInfo` / `clientCapabilities`, plus `_meta.traceparent` /
    /// > `tracestate` when a trace-context provider is installed) is injected
    /// > upstream by
    /// > [`Client::call_batch`](crate::client::Client::call_batch) via the same
    /// > assembly path single sends use, so batched requests carry the same
    /// > metadata.
    ///
    /// # Errors
    /// - [`ErrorCode::InvalidRequest`] if `items` is empty (enforced by [`MessageBatch`])
    /// - [`ErrorCode::InvalidRequest`] if `items` contains duplicate request IDs
    /// - Transport error if the underlying sender fails
    pub(super) async fn send_batch(
        &self,
        items: Vec<MessageEnvelope>,
    ) -> Result<
        Vec<(
            tokio::sync::oneshot::Receiver<Response>,
            QueuedRequestGuard<'_>,
        )>,
        Error,
    > {
        validate_batch_ids(&items)?;
        #[cfg(not(feature = "legacy-spec"))]
        validate_no_listen(&items)?;

        // Each slot's guard goes back to the caller with its receiver, and
        // releases the slot however the wait for that reply ends. Until then
        // it does the same for every way out of here: a batch that cannot be
        // built, a write that fails.
        let mut slots = Vec::new();
        let mut envelopes = Vec::new();

        for envelope in items {
            if let MessageEnvelope::Request(ref req) = envelope {
                slots.push(self.pending.push_guarded(&req.id()));
            }
            envelopes.push(envelope);
        }

        let batch = MessageBatch::new(envelopes)?;
        self.sender.send(Message::Batch(batch)).await?;

        Ok(slots)
    }

    /// Sends the response to MCP server
    #[inline]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    pub(super) async fn send_response(&self, resp: Response) {
        send_response_impl(&self.sender, resp).await;
    }

    /// Sends a notification to MCP server
    #[inline]
    pub(super) async fn send_notification(&self, notification: Notification) -> Result<(), Error> {
        self.sender.send(notification.into()).await
    }

    /// Updates [`Root`] cache
    pub(super) fn notify_roots_changed(&mut self, roots: Vec<Root>) {
        self.roots.update(roots);
    }

    #[inline]
    fn start(self, mut rx: TransportProtoReceiver) -> Self {
        let pending = self.pending.clone();
        let token = self.token.clone();
        let responder = Arc::new(Responder {
            sender: self.sender.clone(),
            roots: self.roots.inner.clone(),
            sampling_handler: self.sampling_handler.clone(),
            elicitation_handler: self.elicitation_handler.clone(),
            #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
            tasks: self.tasks.clone(),
            #[cfg(not(feature = "legacy-spec"))]
            peer_mode: self.peer_mode.clone(),
            token: token.clone(),
        });
        let notifications = Notifications::start(self.notification_handler.clone());

        #[cfg(not(feature = "legacy-spec"))]
        let peer_mode = self.peer_mode.clone();
        #[cfg(not(feature = "legacy-spec"))]
        let ack_waiters = self.ack_waiters.clone();
        #[cfg(not(feature = "legacy-spec"))]
        let subscription_filters = self.subscription_filters.clone();

        // Nothing in this loop awaits a handler: an answer is completed where
        // it lands, a server request is answered on a task of its own, and a
        // notification is queued for its handler. Awaiting either here held
        // the answers to every other call behind it -- behind a handler slow
        // enough, until those calls timed out with their answers already
        // there (#139).
        tokio::task::spawn(async move {
            let ended_by_peer = loop {
                // Cancellation is a first-class exit here, not just an EOF the
                // receiver happens to report: over HTTP the receiver holds a
                // sender clone of its own channel, so `recv` never ends by
                // itself and a disconnect would otherwise leave this task
                // running against a transport that is already gone.
                let msg = tokio::select! {
                    biased;
                    _ = token.cancelled() => break false,
                    msg = rx.recv() => match msg {
                        Ok(msg) => msg,
                        Err(_) => break true,
                    },
                };

                match msg {
                    Message::Response(resp) => pending.complete(resp),
                    Message::Request(req) => responder.answer(req),
                    Message::Notification(notification) => {
                        #[cfg(not(feature = "legacy-spec"))]
                        {
                            complete_ack(&notification, &ack_waiters, &subscription_filters);
                            if !admitted(&notification, &subscription_filters, &peer_mode) {
                                continue;
                            }
                        }
                        notifications.deliver(notification, &token).await;
                    }
                    Message::Batch(batch) => {
                        // JSON-RPC 2.0 section 6 allows either peer to send a batch
                        // containing any mix of Requests, Notifications, and
                        // Responses.
                        //
                        // The answers are completed first, before anything
                        // else in the batch can wait: queueing a notification
                        // waits once the handlers are a whole queue behind.
                        let mut requests = Vec::new();
                        let mut admitted_notifications = Vec::new();
                        for envelope in batch {
                            match envelope {
                                MessageEnvelope::Response(resp) => pending.complete(resp),
                                MessageEnvelope::Request(req) => requests.push(req),
                                // A batched notification is still a
                                // notification: an acknowledgment arriving this
                                // way has to resolve `listen`, and a tagged
                                // notification has to face the same filter it
                                // would on its own. Batching is a framing
                                // choice of the peer's, not a way around the
                                // subscription's scope.
                                MessageEnvelope::Notification(notification) => {
                                    #[cfg(not(feature = "legacy-spec"))]
                                    {
                                        complete_ack(
                                            &notification,
                                            &ack_waiters,
                                            &subscription_filters,
                                        );
                                        if !admitted(
                                            &notification,
                                            &subscription_filters,
                                            &peer_mode,
                                        ) {
                                            continue;
                                        }
                                    }
                                    admitted_notifications.push(notification);
                                }
                            }
                        }
                        responder.answer_batch(requests);
                        for notification in admitted_notifications {
                            notifications.deliver(notification, &token).await;
                        }
                    }
                }
            };
            if ended_by_peer {
                // What the peer sent before it went is still handled, but not
                // waited for: failing the calls to a server that is gone does
                // not wait on a slow handler, as no answer does (#139).
                notifications.finish();
                // A call made from now on fails at once instead of waiting out
                // its timeout for an answer nothing is left to read (#179).
                token.cancel();
            } else {
                // A disconnect drops what is still queued.
                notifications.abort();
            }
            // The transport is gone -- a stdio peer exited, or the connection
            // was cancelled -- so nothing can complete these any more. Left
            // alone, a `subscriptions/listen` slot would hold its holder
            // forever: it carries no TTL to expire it, and `Subscription::closed`
            // awaits exactly this receiver. Dropping the senders resolves them
            // as `SubscriptionEnd::Abrupt`, which is what happened.
            pending.abandon_all();
        });
        self
    }
}

/// How many notifications can wait for their handlers before the receive loop
/// waits for room.
///
/// Room enough that only handlers hopelessly behind the server ever fill it;
/// past that the loop waits, as it once did for every handler, rather than
/// queue without bound.
const NOTIFICATION_QUEUE: usize = 1024;

/// Hands notifications to the client's handlers on a task of its own, in the
/// order they arrived.
///
/// Not a task per notification: their order is something a handler sees --
/// progress, a log -- so they queue, and the next waits for the one before it.
/// The answers to calls do not queue behind them, so a call can return before
/// a handler has run for a notification that arrived ahead of its answer.
struct Notifications {
    /// The queue in front of the delivery task.
    queue: tokio::sync::mpsc::Sender<Notification>,
    /// Stops the delivery task between two notifications, for `abort`.
    stop: CancellationToken,
}

impl Notifications {
    /// Starts the delivery task.
    ///
    /// It starts whether or not anything is subscribed yet: a handler
    /// subscribed after `connect` goes into the same map and has to see what
    /// arrives from then on (#180).
    ///
    /// The task ends once its queue is closed and empty, see `finish`, or on
    /// `abort`, between two notifications: the handler running then finishes,
    /// and what is still queued is dropped.
    fn start(handler: Arc<NotificationsHandler>) -> Self {
        let (queue, mut queued) = tokio::sync::mpsc::channel(NOTIFICATION_QUEUE);
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        tokio::spawn(async move {
            loop {
                let notification = tokio::select! {
                    biased;
                    _ = stopped.cancelled() => break,
                    notification = queued.recv() => match notification {
                        Some(notification) => notification,
                        None => break,
                    },
                };
                handler.notify(notification).await;
            }
        });

        Self { queue, stop }
    }

    /// Closes the queue: the delivery task handles what is in it, then ends.
    /// Nothing waits for that.
    fn finish(self) {
        drop(self.queue);
    }

    /// Stops the delivery task before the next notification, dropping what is
    /// still queued.
    fn abort(self) {
        self.stop.cancel();
    }

    /// Queues `notification` for its handler.
    ///
    /// Waits only while the queue is full, and not past `token`: a notification
    /// for a client that is going away is dropped.
    async fn deliver(&self, notification: Notification, token: &CancellationToken) {
        tokio::select! {
            biased;
            _ = token.cancelled() => {}
            // An error is a delivery task that is gone: cancelled, or ended by
            // a handler that panicked. Either way there is no one left to
            // deliver to.
            _ = self.queue.send(notification) => {}
        }
    }
}

/// What answering a server-initiated request takes, shared by the tasks the
/// receive loop spawns to answer them.
///
/// A task per request rather than the receive loop itself: a sampling or
/// elicitation handler can wait on a person, and the answers to every other
/// call would wait with it. Requests are independent of each other, so unlike
/// notifications they need no order.
struct Responder {
    sender: TransportProtoSender,
    roots: Arc<RwLock<Vec<Root>>>,
    sampling_handler: Option<SamplingHandler>,
    elicitation_handler: Option<ElicitationHandler>,
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    tasks: Arc<TaskTracker>,
    #[cfg(not(feature = "legacy-spec"))]
    peer_mode: crate::shared::PeerMode,
    /// The transport's: an answer nothing can carry any more is not worth
    /// waiting on a handler for.
    token: CancellationToken,
}

impl Responder {
    /// Answers `req` on a task of its own.
    fn answer(self: &Arc<Self>, req: Request) {
        let responder = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = responder.token.cancelled() => {}
                resp = responder.dispatch(req) => send_response_impl(&responder.sender, resp).await,
            }
        });
    }

    /// Answers the requests of one batch on a task of their own, with one
    /// batch: JSON-RPC 2.0 section 6 has the response to a batch be an array.
    ///
    /// A batch of nothing but notifications and responses gets no reply at
    /// all, which is what the same section asks for.
    fn answer_batch(self: &Arc<Self>, requests: Vec<Request>) {
        if requests.is_empty() {
            return;
        }

        let responder = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = responder.token.cancelled() => {}
                responses = responder.dispatch_all(requests) => {
                    if let Ok(batch) = MessageBatch::new(responses)
                        && let Err(_err) = responder.sender.send(Message::Batch(batch)).await
                    {
                        #[cfg(feature = "tracing")]
                        tracing::error!("Error sending batch response: {_err:?}");
                    }
                }
            }
        });
    }

    /// Dispatches the requests of one batch together, and returns their
    /// responses in the order of the requests.
    async fn dispatch_all(&self, requests: Vec<Request>) -> Vec<MessageEnvelope> {
        use futures_util::future::join_all;

        let responses = requests
            .into_iter()
            .map(|req| async move { MessageEnvelope::Response(self.dispatch(req).await) });

        join_all(responses).await
    }

    #[inline]
    async fn dispatch(&self, req: Request) -> Response {
        dispatch_request(
            req,
            &self.roots,
            &self.sampling_handler,
            &self.elicitation_handler,
            #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
            &self.tasks,
            #[cfg(not(feature = "legacy-spec"))]
            &self.peer_mode,
        )
        .await
    }
}

#[inline]
async fn send_response_impl(sender: &TransportProtoSender, resp: Response) {
    if let Err(_err) = sender.send(resp.into()).await {
        #[cfg(feature = "tracing")]
        tracing::error!("Error sending response: {_err:?}");
    }
}

/// Dispatches a server-initiated [`Request`] to the appropriate handler and
/// returns the [`Response`] to send back. Unknown methods produce a
/// [`ErrorCode::MethodNotFound`] error response so the peer is never left
/// waiting for a reply that will never arrive.
///
/// Under MCP 2026-07-28 the legacy server-initiated methods
/// (`sampling/createMessage`, `roots/list`) are dispatched **only** once the
/// dual-mode fallback (issue #84) has marked the peer legacy: a 2026-07-28 client
/// advertises neither capability, so a 2026-07-28 peer asking for them is out of
/// contract and is answered `MethodNotFound` like any unknown method,
/// instead of silently running the configured handler.
#[inline]
async fn dispatch_request(
    req: Request,
    roots: &Arc<RwLock<Vec<Root>>>,
    sampling_handler: &Option<SamplingHandler>,
    elicitation_handler: &Option<ElicitationHandler>,
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))] tasks: &Arc<TaskTracker>,
    #[cfg(not(feature = "legacy-spec"))] peer_mode: &crate::shared::PeerMode,
) -> Response {
    // The legacy build is legacy by construction; the 2026-07-28 build reads the
    // switch per dispatch so a post-fallback flip is observed immediately.
    #[cfg(not(feature = "legacy-spec"))]
    let legacy_peer = peer_mode.is_legacy();
    #[cfg(feature = "legacy-spec")]
    let legacy_peer = true;

    let req_id = req.id();
    match req.method.as_str() {
        crate::types::sampling::commands::CREATE if legacy_peer => {
            handle_sampling(
                req,
                sampling_handler,
                #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
                tasks,
            )
            .await
        }
        crate::types::elicitation::commands::CREATE => {
            handle_elicitation(
                req,
                elicitation_handler,
                #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
                tasks,
            )
            .await
        }
        crate::types::root::commands::LIST if legacy_peer => handle_roots(req, roots).await,
        #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
        crate::types::task::commands::RESULT => get_task_result(req, tasks).await,
        #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
        crate::types::task::commands::LIST => handle_list_tasks(req, tasks),
        #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
        crate::types::task::commands::CANCEL => cancel_task(req, tasks),
        #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
        crate::types::task::commands::GET => get_task(req, tasks),
        _ => ErrorCode::MethodNotFound.into_response(req_id),
    }
}

/// Completes the waiter for a `notifications/subscriptions/acknowledged`.
///
/// The acknowledgment is a protocol-level message, but it is still forwarded to
/// the user's notification handlers afterwards -- a client that wants to watch
/// its own subscriptions being established can subscribe to it like any other
/// event.
#[inline]
#[cfg(not(feature = "legacy-spec"))]
fn complete_ack(
    notification: &Notification,
    waiters: &crate::client::subscription::AckWaiters,
    filters: &crate::client::subscription::SubscriptionStates,
) {
    if notification.method != crate::types::subscription::commands::ACKNOWLEDGED {
        return;
    }

    let Ok((id, filter)) = crate::client::subscription::parse_ack(notification) else {
        #[cfg(feature = "tracing")]
        tracing::warn!(logger = "neva", "malformed subscription acknowledgment");
        return;
    };

    // The handshake completing -- unless the acknowledgment is one `listen`
    // will refuse, in which case the subscription stays pending and delivers
    // nothing while the waiter below carries the acknowledgment on to be
    // rejected.
    if let Some(mut entry) = filters.get_mut(&id)
        && !entry.acknowledge(&filter)
    {
        #[cfg(feature = "tracing")]
        tracing::warn!(
            logger = "neva",
            subscription = %id,
            "not establishing a subscription on an acknowledgment broader than its request"
        );
    }

    if let Some((_, waiter)) = waiters.remove(&id) {
        let _ = waiter.send(filter);
    }
}

/// Whether a notification belongs on this client's stream at all.
///
/// The spec forbids a server from sending a type the client did not request,
/// but nothing downstream would notice if it did: notifications go straight to
/// the client's global handlers, which know nothing about subscriptions. So the
/// promise is enforced here, at the one place that can, in two parts.
///
/// A notification carrying a subscription id must be one that subscription
/// acknowledged -- which also means there has to *be* an acknowledgment: the
/// handshake requires it to come first, and a subscription still pending may
/// yet be rejected, leaving handlers to have seen events from a stream
/// `Client::listen` reports as never established. One *without* a usable id
/// must not be a subscribable type at
/// all: under MCP 2026-07-28 those travel on a subscription and nowhere else,
/// so an untagged (or unparseably tagged) `tools/list_changed` is a category
/// nothing in this client asked for, arriving with nothing to check it against.
/// Untagged request-scoped notifications -- progress and log messages -- belong
/// to no subscription and pass through untouched, as do all of them when the
/// dual-mode fallback has landed on a legacy peer, which pushes list-changed
/// notifications on its own and has no subscriptions to tag them with.
#[cfg(not(feature = "legacy-spec"))]
#[inline]
fn admitted(
    notification: &Notification,
    filters: &crate::client::subscription::SubscriptionStates,
    peer_mode: &crate::shared::PeerMode,
) -> bool {
    // The acknowledgment is the subscription's own handshake, not one of the
    // categories a filter selects.
    if notification.method == crate::types::subscription::commands::ACKNOWLEDGED {
        return true;
    }

    let params = notification.params.as_ref();
    let tagged = params
        .and_then(|params| params.get("_meta"))
        .and_then(|meta| meta.get(crate::types::SUBSCRIPTION_ID_KEY))
        .and_then(|id| serde_json::from_value::<RequestId>(id.clone()).ok());

    let Some(id) = tagged else {
        let admitted = peer_mode.is_legacy()
            || !crate::types::subscription::is_subscribable(&notification.method);

        #[cfg(feature = "tracing")]
        if !admitted {
            tracing::warn!(
                logger = "neva",
                method = %notification.method,
                "dropping a subscription-only notification that carries no usable subscription id"
            );
        }

        return admitted;
    };

    let uri = params
        .and_then(|params| params.get("uri"))
        .and_then(|uri| uri.as_str())
        .map(crate::types::Uri::from);

    let admitted = filters.get(&id).is_some_and(|state| {
        state
            .established()
            .is_some_and(|filter| filter.matches(&notification.method, uri.as_ref()))
    });

    #[cfg(feature = "tracing")]
    if !admitted {
        tracing::warn!(
            logger = "neva",
            method = %notification.method,
            subscription = %id,
            "dropping a notification its subscription has not acknowledged"
        );
    }

    admitted
}

#[inline]
async fn handle_roots(req: Request, roots: &Arc<RwLock<Vec<Root>>>) -> Response {
    let roots = {
        let roots = roots.read().await;
        ListRootsResult::from(roots.to_vec())
    };
    roots.into_response(req.id())
}

#[inline]
#[cfg(any(not(feature = "tasks"), not(feature = "legacy-spec")))]
async fn handle_sampling(req: Request, handler: &Option<SamplingHandler>) -> Response {
    let id = req.id();
    if let Some(handler) = &handler {
        let Some(params) = req.params else {
            return Response::error(id, Error::from(ErrorCode::InvalidParams));
        };
        let Ok(params) = serde_json::from_value(params) else {
            return Response::error(id, Error::from(ErrorCode::ParseError));
        };
        match handler(params).await {
            Ok(result) => result.into_response(id),
            Err(err) => Response::error(id, err),
        }
    } else {
        Response::error(
            id,
            Error::new(
                ErrorCode::MethodNotFound,
                "Client does not support sampling requests",
            ),
        )
    }
}

#[inline]
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
async fn handle_sampling(
    req: Request,
    handler: &Option<SamplingHandler>,
    tasks: &Arc<TaskTracker>,
) -> Response {
    let id = req.id();
    if let Some(handler) = &handler {
        let Some(params) = req.params else {
            return Response::error(id, Error::from(ErrorCode::InvalidParams));
        };
        let Ok(params) = serde_json::from_value::<CreateMessageRequestParams>(params) else {
            return Response::error(id, Error::from(ErrorCode::ParseError));
        };
        if let Some(task_meta) = params.task {
            let task = Task::from(task_meta);
            let handle = tasks.track(task.clone());

            let task_id = task.id.clone();
            let handler = handler.clone();
            let tasks = tasks.clone();
            tokio::spawn(async move {
                tokio::select! {
                    result = handler(params) => match result {
                        Ok(result) => {
                            tasks.complete(&task_id);
                            handle.set_result(result);
                        }
                        Err(err) => {
                            tasks.fail(&task_id);
                            handle.set_error(err);
                        }
                    },
                    _ = handle.cancelled() => {}
                }
            });
            CreateTaskResult::new(task).into_response(id)
        } else {
            match handler(params).await {
                Ok(result) => result.into_response(id),
                Err(err) => Response::error(id, err),
            }
        }
    } else {
        Response::error(
            id,
            Error::new(
                ErrorCode::MethodNotFound,
                "Client does not support sampling requests",
            ),
        )
    }
}

#[inline]
#[cfg(any(not(feature = "tasks"), not(feature = "legacy-spec")))]
async fn handle_elicitation(req: Request, handler: &Option<ElicitationHandler>) -> Response {
    let id = req.id();
    if let Some(handler) = &handler {
        let Some(params) = req.params else {
            return Response::error(id, Error::from(ErrorCode::InvalidParams));
        };
        let Ok(params) = serde_json::from_value(params) else {
            return Response::error(id, Error::from(ErrorCode::ParseError));
        };
        let result = handler(params).await;
        result.into_response(id)
    } else {
        Response::error(
            id,
            Error::new(
                ErrorCode::MethodNotFound,
                "Client does not support elicitation requests",
            ),
        )
    }
}

#[inline]
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
async fn handle_elicitation(
    req: Request,
    handler: &Option<ElicitationHandler>,
    tasks: &Arc<TaskTracker>,
) -> Response {
    let id = req.id();
    if let Some(handler) = &handler {
        let Some(params) = req.params else {
            return Response::error(id, Error::from(ErrorCode::InvalidParams));
        };
        let Ok(params) = serde_json::from_value(params) else {
            return Response::error(id, Error::from(ErrorCode::ParseError));
        };
        if let ElicitRequestParams::Url(url_params) = &params
            && let Some(task_meta) = &url_params.task
        {
            let task = Task::from(*task_meta);
            let handle = tasks.track(task.clone());

            let task_id = task.id.clone();
            let handler = handler.clone();
            let tasks = tasks.clone();
            tokio::spawn(async move {
                tokio::select! {
                    result = handler(params) => {
                        tasks.complete(&task_id);
                        handle.set_result(result);
                    },
                    _ = handle.cancelled() => {}
                }
            });
            CreateTaskResult::new(task).into_response(id)
        } else {
            let result = handler(params).await;
            result.into_response(id)
        }
    } else {
        Response::error(
            id,
            Error::new(
                ErrorCode::MethodNotFound,
                "Client does not support elicitation requests",
            ),
        )
    }
}

#[inline]
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
fn handle_list_tasks(req: Request, tasks: &Arc<TaskTracker>) -> Response {
    let id = req.id();
    let cursor = match req.params {
        None => None,
        Some(p) => match serde_json::from_value::<ListTasksRequestParams>(p) {
            Ok(params) => params.cursor,
            Err(e) => return Response::error(id, Error::new(ErrorCode::InvalidParams, e)),
        },
    };
    ListTasksResult::from(tasks.tasks().paginate(cursor, DEFAULT_PAGE_SIZE)).into_response(id)
}

#[inline]
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
fn cancel_task(req: Request, tasks: &Arc<TaskTracker>) -> Response {
    let id = req.id();
    let Some(params) = req.params else {
        return Response::error(id, Error::from(ErrorCode::InvalidParams));
    };
    let Ok(params) = serde_json::from_value::<CancelTaskRequestParams>(params) else {
        return Response::error(id, Error::from(ErrorCode::ParseError));
    };
    match tasks.cancel(&params.id) {
        Ok(task) => task.into_response(id),
        Err(err) => Response::error(id, Error::new(ErrorCode::InvalidParams, err.to_string())),
    }
}

#[inline]
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
fn get_task(req: Request, tasks: &Arc<TaskTracker>) -> Response {
    let id = req.id();
    let Some(params) = req.params else {
        return Response::error(id, Error::from(ErrorCode::InvalidParams));
    };
    let Ok(params) = serde_json::from_value::<GetTaskRequestParams>(params) else {
        return Response::error(id, Error::from(ErrorCode::ParseError));
    };
    match tasks.get_status(&params.id) {
        Ok(task) => task.into_response(id),
        Err(err) => Response::error(id, Error::new(ErrorCode::InvalidParams, err.to_string())),
    }
}

#[inline]
#[cfg(all(feature = "tasks", feature = "legacy-spec"))]
async fn get_task_result(req: Request, tasks: &Arc<TaskTracker>) -> Response {
    let id = req.id();
    let Some(params) = req.params else {
        return Response::error(id, Error::from(ErrorCode::InvalidParams));
    };
    let Ok(params) = serde_json::from_value::<GetTaskPayloadRequestParams>(params) else {
        return Response::error(id, Error::from(ErrorCode::ParseError));
    };
    // An error is the tracker's own (an unknown or cancelled task) or the one
    // the task failed with, and either goes out with its code, as the server
    // answers `tasks/result`.
    match tasks.get_result(&params.id).await {
        Ok(task) => task.into_response(id),
        Err(err) => Response::error(id, err),
    }
}

/// Validates that no two [`Request`] envelopes in a batch share the same ID.
///
/// JSON-RPC 2.0 section 6 does not explicitly forbid duplicate IDs in a batch, but
/// duplicate IDs make response-to-request correlation ambiguous on the client
/// side -- [`crate::shared::RequestQueue::push`] would silently overwrite the
/// earlier waiter, causing it to time out even when a response arrives.
///
/// This is a client-side defensive check, not a spec requirement.
#[inline]
fn validate_batch_ids(items: &[MessageEnvelope]) -> Result<(), Error> {
    let mut seen = std::collections::HashSet::new();
    for envelope in items {
        if let MessageEnvelope::Request(req) = envelope
            && !seen.insert(req.id())
        {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "batch contains duplicate request IDs",
            ));
        }
    }
    Ok(())
}

/// Rejects a `subscriptions/listen` placed in a batch.
///
/// A batch slot is an ordinary request slot: its wait is held to the request
/// timeout and hands back a plain [`Response`], with no acknowledgment waiter, no accepted
/// filter, and no [`Subscription`] handle. There would be nothing to cancel the
/// stream with and nothing to close it on timeout, so the subscription would
/// outlive the call that opened it, server-side and on the wire both.
///
/// [`Subscription`]: crate::client::Subscription
#[inline]
#[cfg(not(feature = "legacy-spec"))]
fn validate_no_listen(items: &[MessageEnvelope]) -> Result<(), Error> {
    let listens = items.iter().any(|env| {
        matches!(env, MessageEnvelope::Request(req)
            if req.method == crate::types::subscription::commands::LISTEN)
    });

    if listens {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "batch contains `subscriptions/listen`; open subscriptions with `Client::listen`",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use tokio::time::Instant;

    #[tokio::test]
    #[cfg(feature = "http-client")]
    async fn cancelled_transport_fails_pending_request_immediately() {
        use tokio::time::{Duration, timeout};

        let token = CancellationToken::new();
        let handler = RequestHandler::new(
            TransportProto::HttpClient(Box::default()),
            &McpOptions::default(),
            Arc::default(),
            token.clone(),
        );

        // The transport was never started -- nothing will ever answer.
        let req = Request::new(Some(RequestId::Number(1)), "ping", None::<()>);
        let pending = handler.send_request(req);
        tokio::pin!(pending);

        // The await parks (no response, no cancellation)...
        assert!(
            timeout(Duration::from_millis(50), pending.as_mut())
                .await
                .is_err(),
            "request should still be pending"
        );

        // ...and cancelling the transport token unblocks it immediately,
        // long before the 10s request timeout.
        token.cancel();
        let result = timeout(Duration::from_millis(100), pending)
            .await
            .expect("cancellation must unblock the pending request");
        assert!(result.is_err(), "the aborted request must surface an error");
    }

    /// <https://github.com/RomanEmreis/neva/issues/179>: a stdio server that
    /// exits ends the stream, so neither the request it took with it nor one
    /// sent once it is gone waits out the request timeout.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stdio_server_that_exits_fails_requests_at_once() {
        use tokio::time::{Duration, timeout};

        // Reads one line, the first request, and exits without answering it.
        let mut options = McpOptions::default()
            .with_stdio("sh", ["-c", "read line"])
            .with_timeout(Duration::from_secs(60));
        let Ok((transport, handle)) = options.start_transport() else {
            panic!("`sh` must be spawnable");
        };
        let handler = RequestHandler::new(transport, &options, Arc::default(), handle.token);

        for (id, when) in [(1, "in flight"), (2, "sent after the server exited")] {
            let req = Request::new(Some(RequestId::Number(id)), "ping", None::<()>);
            let result = timeout(Duration::from_secs(5), handler.send_request(req))
                .await
                .unwrap_or_else(|_| panic!("a request {when} must fail at once"));
            let Err(err) = result else {
                panic!("nothing can answer a request {when}");
            };
            assert_ne!(
                err.code,
                ErrorCode::Timeout,
                "a request {when} must not fail as a timeout: {err}"
            );
        }
    }

    /// A notification read before the end of input still reaches its handler:
    /// the end of the stream cancels the transport, and that must not drop what
    /// is queued for the handlers (#179).
    #[tokio::test]
    async fn a_notification_read_before_the_end_of_input_is_handled() {
        use tokio::sync::Notify;
        use tokio::time::{Duration, timeout};

        let handled = Arc::new(Notify::new());
        let mut options = McpOptions::default();
        let seen = handled.clone();
        options
            .notification_handler
            .get_or_insert_default()
            .subscribe("notifications/message", move |_| {
                let seen = seen.clone();
                async move { seen.notify_one() }
            });
        let wired = Wired::connect(&options);
        wired
            .arrive(Notification::new(
                "notifications/message",
                Some(serde_json::json!({ "level": "info", "data": "last" })),
            ))
            .await;
        wired
            .inbound
            .send(Err(Error::new(ErrorCode::InvalidRequest, "end of stream")))
            .await
            .expect("the receive loop is running");

        timeout(Duration::from_secs(2), handled.notified())
            .await
            .expect("the notification read before the end of input must reach its handler");
    }

    #[tokio::test]
    async fn batch_responses_are_distributed_individually() {
        use crate::types::MessageBatch;
        use serde_json::json;
        use tokio::time::{Duration, timeout};

        let queue = RequestQueue::default();

        let id1 = RequestId::Number(1);
        let id2 = RequestId::Number(2);

        let rx1 = queue.push(&id1);
        let rx2 = queue.push(&id2);

        let resp1 = Response::success(id1.clone(), json!({"result": "a"}));
        // A Request envelope in the middle -- must be skipped, not completed
        let dummy_req = Request::new(Some(RequestId::Number(99)), "ping", None::<()>);
        let resp2 = Response::success(id2.clone(), json!({"result": "b"}));

        let batch = MessageBatch::new(vec![
            MessageEnvelope::Response(resp1),
            MessageEnvelope::Request(dummy_req),
            MessageEnvelope::Response(resp2),
        ])
        .expect("batch must not be empty");

        // Simulate the batch receive arm
        for envelope in batch {
            if let MessageEnvelope::Response(resp) = envelope {
                queue.complete(resp);
            }
        }

        assert!(
            timeout(Duration::from_millis(100), rx1).await.is_ok(),
            "rx1 should have received its response"
        );
        assert!(
            timeout(Duration::from_millis(100), rx2).await.is_ok(),
            "rx2 should have received its response"
        );
    }

    /// The end of the stream does not wait for a notification handler that has
    /// not returned: the calls to a server that is gone fail at once (#179).
    #[tokio::test]
    async fn a_slow_handler_does_not_hold_up_the_end_of_the_stream() {
        use tokio::sync::Notify;
        use tokio::time::{Duration, timeout};

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut options = McpOptions::default().with_timeout(Duration::from_secs(60));
        let (handler_entered, handler_release) = (entered.clone(), release.clone());
        options
            .notification_handler
            .get_or_insert_default()
            .subscribe("notifications/message", move |_| {
                let (entered, release) = (handler_entered.clone(), handler_release.clone());
                async move {
                    entered.notify_one();
                    release.notified().await;
                }
            });
        let mut wired = Wired::connect(&options);
        let Wired {
            handler,
            inbound,
            outbound,
            ..
        } = &mut wired;

        let call = handler.send_request(ping(1));
        let server = async {
            outbound.recv().await.expect("the request goes out");
            arrive(
                inbound,
                Notification::new(
                    "notifications/message",
                    Some(serde_json::json!({ "level": "info", "data": "slow" })),
                ),
            )
            .await;
            entered.notified().await;
            inbound
                .send(Err(Error::new(ErrorCode::InvalidRequest, "end of stream")))
                .await
                .expect("the receive loop is running");
        };

        let (answer, ()) = timeout(Duration::from_secs(2), async { tokio::join!(call, server) })
            .await
            .expect("the end of the stream must not wait for the notification handler");
        assert!(answer.is_err(), "{answer:?}");
        release.notify_one();
    }

    /// A disconnect drops the notifications still queued, as #189 decided:
    /// the handler already running finishes, the next one never starts.
    #[tokio::test]
    async fn a_disconnect_drops_the_queued_notifications() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::Notify;
        use tokio::time::{Duration, sleep};

        let started = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut options = McpOptions::default();
        let (handler_started, handler_entered, handler_release) =
            (started.clone(), entered.clone(), release.clone());
        options
            .notification_handler
            .get_or_insert_default()
            .subscribe("notifications/message", move |_| {
                let (started, entered, release) = (
                    handler_started.clone(),
                    handler_entered.clone(),
                    handler_release.clone(),
                );
                async move {
                    started.fetch_add(1, Ordering::SeqCst);
                    entered.notify_one();
                    release.notified().await;
                }
            });
        let wired = Wired::connect(&options);
        let message = || {
            Notification::new(
                "notifications/message",
                Some(serde_json::json!({ "level": "info", "data": "queued" })),
            )
        };

        wired.arrive(message()).await;
        wired.arrive(message()).await;
        // The first is being handled; the second waits in the queue.
        entered.notified().await;
        wired.token.cancel();
        sleep(Duration::from_millis(50)).await;
        release.notify_one();
        sleep(Duration::from_millis(100)).await;

        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "a notification queued at the disconnect must not reach its handler"
        );
    }

    /// A running client on the far end of a [`StdIoClient::wired`] transport:
    /// what the test sends on `inbound` reaches its receive loop as if the
    /// server had written it, and what it sends lands on `outbound`.
    ///
    /// [`StdIoClient::wired`]: crate::transport::stdio::StdIoClient::wired
    struct Wired {
        handler: RequestHandler,
        inbound: tokio::sync::mpsc::Sender<Result<Message, Error>>,
        outbound: tokio::sync::mpsc::Receiver<Message>,
        token: CancellationToken,
    }

    impl Wired {
        fn connect(options: &McpOptions) -> Self {
            let (transport, inbound, outbound) = crate::transport::stdio::StdIoClient::wired();
            let token = CancellationToken::new();
            let handler = RequestHandler::new(
                TransportProto::StdioClient(transport),
                options,
                options.notification_handler.clone().unwrap_or_default(),
                token.clone(),
            );
            Self {
                handler,
                inbound,
                outbound,
                token,
            }
        }

        async fn arrive(&self, msg: impl Into<Message>) {
            arrive(&self.inbound, msg).await;
        }
    }

    async fn arrive(
        inbound: &tokio::sync::mpsc::Sender<Result<Message, Error>>,
        msg: impl Into<Message>,
    ) {
        inbound
            .send(Ok(msg.into()))
            .await
            .expect("the receive loop is running");
    }

    impl Drop for Wired {
        fn drop(&mut self) {
            self.token.cancel();
        }
    }

    fn ping(id: i64) -> Request {
        Request::new(Some(RequestId::Number(id)), "ping", None::<()>)
    }

    fn pong(id: i64) -> Response {
        Response::success(RequestId::Number(id), serde_json::json!({}))
    }

    fn progress(value: u64) -> Notification {
        Notification::new(
            "notifications/progress",
            Some(serde_json::json!({ "progressToken": 1, "progress": value })),
        )
    }

    /// The answer to a call does not wait for a notification handler that has
    /// not returned, although its notification arrived first (#139).
    #[tokio::test]
    async fn a_slow_notification_handler_does_not_hold_up_an_answer() {
        use tokio::sync::Notify;
        use tokio::time::{Duration, timeout};

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());

        let mut options = McpOptions::default();
        let (handler_entered, handler_release) = (entered.clone(), release.clone());
        options
            .notification_handler
            .get_or_insert_default()
            .subscribe("notifications/message", move |_| {
                let (entered, release) = (handler_entered.clone(), handler_release.clone());
                async move {
                    entered.notify_one();
                    release.notified().await;
                }
            });
        let mut wired = Wired::connect(&options);
        let Wired {
            handler,
            inbound,
            outbound,
            ..
        } = &mut wired;

        let call = handler.send_request(ping(1));
        let server = async {
            let sent = outbound.recv().await.expect("the request goes out");
            assert!(matches!(sent, Message::Request(ref req) if req.id() == RequestId::Number(1)));

            arrive(
                inbound,
                Notification::new(
                    "notifications/message",
                    Some(serde_json::json!({ "level": "info", "data": "slow" })),
                ),
            )
            .await;
            // The handler is running, and returns only when told to.
            entered.notified().await;
            arrive(inbound, pong(1)).await;
        };

        let (answer, ()) = timeout(Duration::from_secs(2), async { tokio::join!(call, server) })
            .await
            .expect("the answer must not wait for the notification handler");
        assert!(answer.is_ok(), "{answer:?}");

        release.notify_one();
    }

    /// The notifications queue for their handler, and reach it in the order
    /// they arrived, the ones a batch carries included.
    #[tokio::test]
    async fn notifications_reach_their_handler_in_order() {
        use tokio::sync::Notify;
        use tokio::time::{Duration, timeout};

        const COUNT: u64 = 300;

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let all_seen = Arc::new(Notify::new());

        let mut options = McpOptions::default();
        let (handler_seen, handler_all_seen) = (seen.clone(), all_seen.clone());
        options
            .notification_handler
            .get_or_insert_default()
            .subscribe("notifications/progress", move |notification| {
                let (seen, all_seen) = (handler_seen.clone(), handler_all_seen.clone());
                async move {
                    let value = notification
                        .params
                        .as_ref()
                        .and_then(|params| params["progress"].as_u64())
                        .expect("a progress value");
                    // A handler that gives way still finishes before the next
                    // one starts.
                    tokio::task::yield_now().await;
                    let mut seen = seen.lock().expect("not poisoned");
                    seen.push(value);
                    if seen.len() as u64 == COUNT {
                        all_seen.notify_one();
                    }
                }
            });
        let wired = Wired::connect(&options);

        for value in 0..100 {
            wired.arrive(progress(value)).await;
        }
        let batch = MessageBatch::new(
            (100..200)
                .map(|value| MessageEnvelope::Notification(progress(value)))
                .collect(),
        )
        .expect("not empty");
        wired.arrive(Message::Batch(batch)).await;
        for value in 200..COUNT {
            wired.arrive(progress(value)).await;
        }

        timeout(Duration::from_secs(5), all_seen.notified())
            .await
            .expect("every notification reaches the handler");
        assert_eq!(
            *seen.lock().expect("not poisoned"),
            (0..COUNT).collect::<Vec<_>>()
        );
    }

    /// The answer to a call does not wait for a server request whose handler
    /// is waiting -- on a person, say -- and that request is still answered
    /// once it returns.
    #[tokio::test]
    async fn a_waiting_request_handler_does_not_hold_up_an_answer() {
        use crate::types::elicitation::{ElicitRequestParams, ElicitResult};
        use tokio::sync::Notify;
        use tokio::time::{Duration, timeout};

        let release = Arc::new(Notify::new());

        let mut options = McpOptions::default();
        let handler_release = release.clone();
        options.add_elicitation_handler(Arc::new(
            move |_params: ElicitRequestParams| -> Pin<
                Box<dyn Future<Output = ElicitResult> + Send + 'static>,
            > {
                let release = handler_release.clone();
                Box::pin(async move {
                    release.notified().await;
                    ElicitResult::decline()
                })
            },
        ));
        let mut wired = Wired::connect(&options);
        let Wired {
            handler,
            inbound,
            outbound,
            ..
        } = &mut wired;

        let call = handler.send_request(ping(1));
        let server = async {
            outbound.recv().await.expect("the request goes out");
            arrive(
                inbound,
                Request::new(
                    Some(RequestId::Number(7)),
                    crate::types::elicitation::commands::CREATE,
                    Some(ElicitRequestParams::form("Your name?")),
                ),
            )
            .await;
            arrive(inbound, pong(1)).await;
        };

        let (answer, ()) = timeout(Duration::from_secs(2), async { tokio::join!(call, server) })
            .await
            .expect("the answer must not wait for the request handler");
        assert!(answer.is_ok(), "{answer:?}");

        release.notify_one();
        let reply = timeout(Duration::from_secs(2), outbound.recv())
            .await
            .expect("the server request is answered")
            .expect("the transport is open");
        assert!(
            matches!(reply, Message::Response(ref resp) if *resp.id() == RequestId::Number(7)),
            "{reply:?}"
        );
    }

    #[tokio::test]
    async fn batch_requests_are_dispatched_concurrently() {
        use crate::types::sampling::{CreateMessageRequestParams, CreateMessageResult};
        use tokio::time::Duration;

        let sampling_handler: Option<SamplingHandler> = Some(Arc::new(
            |_params: CreateMessageRequestParams| -> Pin<
                Box<dyn Future<Output = Result<CreateMessageResult, Error>> + Send + 'static>,
            > {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    Ok(CreateMessageResult::assistant())
                })
            },
        ));

        let requests = vec![
            Request::new(
                Some(RequestId::Number(1)),
                crate::types::sampling::commands::CREATE,
                Some(CreateMessageRequestParams::default()),
            ),
            Request::new(
                Some(RequestId::Number(2)),
                crate::types::sampling::commands::CREATE,
                Some(CreateMessageRequestParams::default()),
            ),
        ];

        let responder = Responder {
            sender: TransportProtoSender::None,
            roots: Arc::new(RwLock::new(Vec::<Root>::new())),
            sampling_handler,
            elicitation_handler: None,
            #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
            tasks: Arc::new(crate::shared::TaskTracker::default()),
            // `sampling/createMessage` is a legacy server-initiated method, so
            // the dispatcher only runs the handler for a legacy peer.
            #[cfg(not(feature = "legacy-spec"))]
            peer_mode: {
                let mode = crate::shared::PeerMode::default();
                mode.set_legacy();
                mode
            },
            token: CancellationToken::new(),
        };

        let started = Instant::now();
        let responses = responder.dispatch_all(requests).await;

        assert_eq!(responses.len(), 2);
        assert!(
            started.elapsed() < Duration::from_millis(180),
            "batch requests should run concurrently"
        );
        let ids: Vec<_> = responses
            .iter()
            .map(|envelope| match envelope {
                MessageEnvelope::Response(resp) => resp.id().clone(),
                other => panic!("a batch is answered with responses, got {other:?}"),
            })
            .collect();
        assert_eq!(
            ids,
            [RequestId::Number(1), RequestId::Number(2)],
            "in the order of the requests"
        );
    }

    /// Legacy server-initiated methods are out of contract for a 2026-07-28 peer:
    /// the client advertises neither `sampling` nor `roots`, so the
    /// configured handlers must stay unreachable until the dual-mode
    /// fallback marks the peer legacy.
    #[cfg(not(feature = "legacy-spec"))]
    #[tokio::test]
    async fn legacy_server_push_is_gated_on_the_peer_mode() {
        use crate::types::sampling::{CreateMessageRequestParams, CreateMessageResult};

        let roots = Arc::new(RwLock::new(Vec::<Root>::new()));
        let sampling_handler: Option<SamplingHandler> = Some(Arc::new(
            |_params: CreateMessageRequestParams| -> Pin<
                Box<dyn Future<Output = Result<CreateMessageResult, Error>> + Send + 'static>,
            > { Box::pin(async move { Ok(CreateMessageResult::assistant()) }) },
        ));
        let elicitation_handler = None;
        let peer_mode = crate::shared::PeerMode::default();

        // `sampling/createMessage` needs well-formed params to reach its
        // handler at all, so the gate is what the assertions isolate.
        let request = |method: &str| match method {
            crate::types::sampling::commands::CREATE => Request::new(
                Some(RequestId::Number(1)),
                method,
                Some(CreateMessageRequestParams::default()),
            ),
            _ => Request::new(Some(RequestId::Number(1)), method, None::<()>),
        };

        let dispatch = async |method: &str, peer_mode: &crate::shared::PeerMode| {
            dispatch_request(
                request(method),
                &roots,
                &sampling_handler,
                &elicitation_handler,
                #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
                &Arc::new(crate::shared::TaskTracker::default()),
                peer_mode,
            )
            .await
        };

        for method in [
            crate::types::sampling::commands::CREATE,
            crate::types::root::commands::LIST,
        ] {
            let resp = dispatch(method, &peer_mode).await;
            let Response::Err(err) = resp else {
                panic!("a 2026-07-28 peer must not reach the legacy `{method}` handler");
            };
            assert_eq!(err.error.code, ErrorCode::MethodNotFound);
        }

        // After the fallback the very same requests are in contract again.
        peer_mode.set_legacy();
        for method in [
            crate::types::sampling::commands::CREATE,
            crate::types::root::commands::LIST,
        ] {
            assert!(
                matches!(dispatch(method, &peer_mode).await, Response::Ok(_)),
                "a legacy peer must reach the `{method}` handler"
            );
        }
    }

    fn failing_sampling() -> Option<SamplingHandler> {
        Some(Arc::new(|_params| {
            Box::pin(async {
                Err(Error::new(
                    ErrorCode::InternalError,
                    "could not reach the model server",
                ))
            })
        }))
    }

    /// The legacy server-push path, wherever it runs: a 2026-07-28 build gets
    /// there after the dual-mode fallback.
    async fn dispatch_legacy(req: Request, sampling: &Option<SamplingHandler>) -> Response {
        #[cfg(not(feature = "legacy-spec"))]
        let peer_mode = {
            let peer_mode = crate::shared::PeerMode::default();
            peer_mode.set_legacy();
            peer_mode
        };

        dispatch_request(
            req,
            &Arc::new(RwLock::new(Vec::new())),
            sampling,
            &None,
            #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
            &Arc::new(crate::shared::TaskTracker::default()),
            #[cfg(not(feature = "legacy-spec"))]
            &peer_mode,
        )
        .await
    }

    /// A model that cannot answer is the server's answer, not a result.
    #[tokio::test]
    async fn a_sampling_handler_that_fails_answers_its_error() {
        use crate::types::sampling::CreateMessageRequestParams;

        let req = Request::new(
            Some(RequestId::Number(1)),
            crate::types::sampling::commands::CREATE,
            Some(CreateMessageRequestParams::default()),
        );

        let Response::Err(err) = dispatch_legacy(req, &failing_sampling()).await else {
            panic!("a failed sample must be answered with an error");
        };
        assert_eq!(err.error.code, ErrorCode::InternalError);
        assert_eq!(err.error.message, "could not reach the model server");
    }

    /// A task-augmented sample that fails ends its task, and `tasks/result`
    /// answers what it failed with rather than waiting out the TTL.
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    #[tokio::test]
    async fn a_sampling_task_that_fails_answers_its_error() {
        use crate::types::sampling::CreateMessageRequestParams;

        let roots = Arc::new(RwLock::new(Vec::new()));
        let tasks = Arc::new(TaskTracker::default());
        let sampling = failing_sampling();
        let dispatch =
            async |req: Request| dispatch_request(req, &roots, &sampling, &None, &tasks).await;

        let created = dispatch(Request::new(
            Some(RequestId::Number(1)),
            crate::types::sampling::commands::CREATE,
            Some(CreateMessageRequestParams::default().with_ttl(Some(60_000))),
        ))
        .await;
        let Response::Ok(created) = created else {
            panic!("a task-augmented sample answers with its task");
        };
        let task_id = created.result["task"]["taskId"]
            .as_str()
            .expect("a task id")
            .to_owned();

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            dispatch(Request::new(
                Some(RequestId::Number(2)),
                crate::types::task::commands::RESULT,
                Some(serde_json::json!({ "taskId": task_id })),
            )),
        )
        .await
        .expect("`tasks/result` answers without waiting out the TTL");

        let Response::Err(err) = result else {
            panic!("a failed task's result is its error");
        };
        assert_eq!(err.error.code, ErrorCode::InternalError);
        assert_eq!(err.error.message, "could not reach the model server");
    }

    #[test]
    fn validate_batch_ids_rejects_duplicate_request_ids() {
        let req = |id: i64| {
            MessageEnvelope::Request(Request::new(
                Some(RequestId::Number(id)),
                "ping",
                None::<()>,
            ))
        };

        // Unique IDs -- should pass
        assert!(validate_batch_ids(&[req(1), req(2), req(3)]).is_ok());

        // Duplicate ID -- should fail
        let err = validate_batch_ids(&[req(1), req(2), req(1)]).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
    }

    /// Under MCP 2026-07-28 a subscribable notification travels on a
    /// subscription and nowhere else, so one arriving without a usable id has
    /// nothing to be checked against and no subscription to belong to. A peer
    /// reached through the dual-mode fallback is the exception: it pushes
    /// list-changed notifications on its own and has no ids to tag them with.
    #[test]
    #[cfg(not(feature = "legacy-spec"))]
    fn admitted_requires_a_subscription_id_from_a_2026_07_28_peer() {
        use crate::types::SUBSCRIPTION_ID_KEY;

        use crate::client::subscription::SubscriptionState;

        let filters = crate::client::subscription::SubscriptionStates::default();
        filters.insert(
            RequestId::Number(1),
            SubscriptionState::Established(
                crate::types::SubscriptionFilter::new().with_tools_changed(),
            ),
        );

        let tagged = Notification::new(
            crate::types::tool::commands::LIST_CHANGED,
            Some(serde_json::json!({ "_meta": { SUBSCRIPTION_ID_KEY: 1 } })),
        );
        let untagged = Notification::new(crate::types::tool::commands::LIST_CHANGED, None);
        let mistagged = Notification::new(
            crate::types::tool::commands::LIST_CHANGED,
            Some(serde_json::json!({ "_meta": { SUBSCRIPTION_ID_KEY: { "not": "an id" } } })),
        );
        let progress = Notification::new(
            crate::types::notification::commands::PROGRESS,
            Some(serde_json::json!({ "progress": 1 })),
        );

        let peer = crate::shared::PeerMode::default();
        assert!(admitted(&tagged, &filters, &peer));
        assert!(
            !admitted(&untagged, &filters, &peer),
            "a subscription-only notification must carry a subscription id"
        );
        assert!(
            !admitted(&mistagged, &filters, &peer),
            "and one that cannot be parsed is no id at all"
        );
        assert!(
            admitted(&progress, &filters, &peer),
            "request-scoped notifications belong to no subscription"
        );

        // The dual-mode fallback landed on a legacy peer: it has no
        // subscriptions, so nothing it pushes is tagged.
        peer.set_legacy();
        assert!(admitted(&untagged, &filters, &peer));
    }

    /// The acknowledgment is required to be the first message on a
    /// subscription. Until it lands, the subscription may still be rejected or
    /// never answered, so anything tagged with its id would be an event from a
    /// stream `Client::listen` goes on to report as never established.
    #[test]
    #[cfg(not(feature = "legacy-spec"))]
    fn admitted_refuses_a_subscription_that_has_not_acknowledged_yet() {
        use crate::client::subscription::SubscriptionState;
        use crate::types::{SUBSCRIPTION_ID_KEY, SubscriptionFilter};

        let requested = SubscriptionFilter::new().with_tools_changed();
        let filters = crate::client::subscription::SubscriptionStates::default();
        filters.insert(
            RequestId::Number(1),
            SubscriptionState::Pending(requested.clone()),
        );

        let tagged = Notification::new(
            crate::types::tool::commands::LIST_CHANGED,
            Some(serde_json::json!({ "_meta": { SUBSCRIPTION_ID_KEY: 1 } })),
        );
        let peer = crate::shared::PeerMode::default();

        assert!(
            !admitted(&tagged, &filters, &peer),
            "nothing may be delivered before the acknowledgment, however well tagged"
        );

        // An acknowledgment broader than the request establishes nothing:
        // `Client::listen` refuses it, so admitting even the requested
        // categories would deliver events from a subscription the caller is
        // told never opened.
        let overbroad = SubscriptionFilter::new()
            .with_tools_changed()
            .with_prompts_changed();
        assert!(
            !filters
                .get_mut(&RequestId::Number(1))
                .expect("the subscription is tracked")
                .acknowledge(&overbroad)
        );
        assert!(
            !admitted(&tagged, &filters, &peer),
            "an acknowledgment `listen` will reject must not establish the subscription"
        );

        // ...and the same notification is admitted once the handshake completes.
        assert!(
            filters
                .get_mut(&RequestId::Number(1))
                .expect("the subscription is tracked")
                .acknowledge(&requested)
        );

        assert!(admitted(&tagged, &filters, &peer));
    }

    #[test]
    #[cfg(not(feature = "legacy-spec"))]
    fn validate_no_listen_rejects_a_batched_subscription() {
        let listen = MessageEnvelope::Request(Request::new(
            Some(RequestId::Number(1)),
            crate::types::subscription::commands::LISTEN,
            None::<()>,
        ));
        let ping =
            MessageEnvelope::Request(Request::new(Some(RequestId::Number(2)), "ping", None::<()>));

        assert!(validate_no_listen(std::slice::from_ref(&ping)).is_ok());

        let err = validate_no_listen(&[ping, listen]).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn validate_batch_ids_ignores_notifications() {
        let notif = MessageEnvelope::Notification(crate::types::notification::Notification::new(
            "foo", None,
        ));
        let req =
            MessageEnvelope::Request(Request::new(Some(RequestId::Number(1)), "ping", None::<()>));
        // Two notifications with no ID fields -- should not trigger duplicate check
        assert!(validate_batch_ids(&[notif.clone(), req, notif]).is_ok());
    }

    // --- tasks/list omitted-vs-malformed params ---

    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    fn make_tasks_request(params: Option<serde_json::Value>) -> Request {
        Request::new(Some(RequestId::Number(1)), "tasks/list", params)
    }

    #[test]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    fn tasks_list_omitted_params_returns_ok() {
        let tasks = Arc::new(crate::shared::TaskTracker::default());
        let req = make_tasks_request(None);
        let resp = handle_list_tasks(req, &tasks);
        assert!(matches!(resp, Response::Ok(_)));
    }

    #[test]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    fn tasks_list_empty_object_params_returns_ok() {
        let tasks = Arc::new(crate::shared::TaskTracker::default());
        let req = make_tasks_request(Some(serde_json::json!({})));
        let resp = handle_list_tasks(req, &tasks);
        assert!(matches!(resp, Response::Ok(_)));
    }

    #[test]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    fn tasks_list_malformed_cursor_returns_invalid_params() {
        let tasks = Arc::new(crate::shared::TaskTracker::default());
        let req = make_tasks_request(Some(serde_json::json!({"cursor": {"bad": "shape"}})));
        let resp = handle_list_tasks(req, &tasks);
        let Response::Err(err) = resp else {
            panic!("expected error response")
        };
        assert_eq!(err.error.code, ErrorCode::InvalidParams);
    }

    #[test]
    #[cfg(all(feature = "tasks", feature = "legacy-spec"))]
    fn tasks_list_non_object_params_returns_invalid_params() {
        let tasks = Arc::new(crate::shared::TaskTracker::default());
        let req = make_tasks_request(Some(serde_json::json!("not_an_object")));
        let resp = handle_list_tasks(req, &tasks);
        let Response::Err(err) = resp else {
            panic!("expected error response")
        };
        assert_eq!(err.error.code, ErrorCode::InvalidParams);
    }

    #[test]
    fn send_batch_returns_receiver_per_request_not_notification() {
        // Verifies the queue-registration logic: only Request envelopes get a receiver slot.
        // Full integration is tested via call_batch in client.rs.
        let queue = RequestQueue::default();
        let req_id = RequestId::Number(10);

        // Simulate what send_batch does for a [Notification, Request, Notification] batch
        let notification_1 = MessageEnvelope::Notification(
            crate::types::notification::Notification::new("foo", None),
        );
        let request =
            MessageEnvelope::Request(Request::new(Some(req_id.clone()), "ping", None::<()>));
        let notification_2 = MessageEnvelope::Notification(
            crate::types::notification::Notification::new("bar", None),
        );

        let items = vec![notification_1, request, notification_2];
        let mut receivers = Vec::new();
        for envelope in &items {
            if let MessageEnvelope::Request(req) = envelope {
                let id = req.id();
                let receiver = queue.push(&id);
                receivers.push((id, receiver));
            }
        }

        assert_eq!(
            receivers.len(),
            1,
            "exactly one receiver for the one Request"
        );
        assert_eq!(receivers[0].0, req_id, "receiver ID matches request ID");
    }
}
