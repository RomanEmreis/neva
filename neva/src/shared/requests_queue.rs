//! Utilities for tracking requests

use crate::types::{RequestId, Response};
use dashmap::DashMap;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::oneshot;

/// Represents a request handle: where the response to one request goes.
pub(crate) struct RequestHandle {
    sender: oneshot::Sender<Response>,
    /// Which push made this slot, so a guard releases its own slot and never a
    /// later one under the same id.
    slot: u64,
}

/// Represents a request tracking "queue" that holds a hash map of [`oneshot::Sender`] for requests
/// that are awaiting responses.
///
/// It keeps no deadlines. Whoever waits on a slot bounds the wait itself, with
/// `tokio::time::timeout`, and releases the slot however the wait ends: through
/// the [`QueuedRequestGuard`] that [`Self::push_guarded`] hands out, or by
/// [`Self::pop`] for a slot that outlives the call that opened it (a
/// subscription's). A deadline kept here as well tracked every request's
/// timeout twice, behind a lock every answer took (#139).
#[derive(Clone, Default)]
pub(crate) struct RequestQueue {
    pending: Arc<DashMap<RequestId, RequestHandle>>,
    /// Numbers the slots, see [`RequestHandle::slot`].
    next_slot: Arc<AtomicU64>,
}

impl RequestHandle {
    /// Sends a [`Response`] to whoever waits for it
    pub(crate) fn send(self, resp: Response) {
        match self.sender.send(resp) {
            Ok(_) => (),
            Err(_err) => {
                #[cfg(feature = "tracing")]
                tracing::error!(
                    logger = "neva",
                    "Request handler failed to send response: {:?}",
                    _err
                );
            }
        };
    }
}

impl RequestQueue {
    /// Creates a new, empty [`RequestQueue`].
    #[inline]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Pushes a request with [`RequestId`] to the "queue"
    /// and returns a [`oneshot::Receiver`] for the response.
    ///
    /// The slot stays until it is completed or released: prefer
    /// [`Self::push_guarded`] for any wait that can end without an answer.
    /// What takes one is a `subscriptions/listen`, whose slot outlives the
    /// call that opened it and is released by the subscription.
    #[inline]
    #[cfg(any(test, all(feature = "client", not(feature = "legacy-spec"))))]
    pub(crate) fn push(&self, id: &RequestId) -> oneshot::Receiver<Response> {
        self.push_slot(id).0
    }

    /// [`Self::push`], and the number of the slot it made.
    #[inline]
    fn push_slot(&self, id: &RequestId) -> (oneshot::Receiver<Response>, u64) {
        let (sender, receiver) = oneshot::channel();
        let slot = self.next_slot.fetch_add(1, Ordering::Relaxed);
        self.pending
            .insert(id.clone(), RequestHandle { sender, slot });
        (receiver, slot)
    }

    /// [`Self::push`], plus a guard that releases the slot however the wait for
    /// its response ends.
    ///
    /// The guard releases the slot this call made and no other. The client
    /// generates every id it sends, a batch's included, and a server's own
    /// requests carry fresh UUIDs, so for them an id is never in two slots at
    /// once. A task-augmented legacy `elicit` waits under its task's id,
    /// though, and two of them for one task share it: the guard of the first
    /// must not release the slot of the second.
    #[inline]
    #[cfg_attr(not(feature = "legacy-spec"), allow(dead_code))]
    pub(crate) fn push_guarded(
        &self,
        id: &RequestId,
    ) -> (oneshot::Receiver<Response>, QueuedRequestGuard<'_>) {
        let (receiver, slot) = self.push_slot(id);
        (
            receiver,
            QueuedRequestGuard {
                pending: &self.pending,
                id: id.clone(),
                slot,
            },
        )
    }

    /// Pops the [`RequestHandle`] by [`RequestId`] and removes it from the queue
    #[inline]
    pub(crate) fn pop(&self, id: &RequestId) -> Option<RequestHandle> {
        self.pending.remove(id).map(|(_, handle)| handle)
    }

    /// Returns how many requests are currently queued.
    ///
    /// Slots for long-lived requests (`subscriptions/listen`) carry no
    /// deadline, so nothing releases them but whoever gives up on one. This is
    /// how the tests hold that contract.
    #[inline]
    // Its callers are the subscription tests, which the legacy profile compiles
    // out; the profile that keeps them is the one that needs this.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    /// Drops every queued request, closing the receiver each one is awaited on.
    ///
    /// For when no response can arrive any more -- the receive loop has stopped
    /// because the transport is gone. Waiting out the timeout would be
    /// pointless for ordinary requests and endless for a `subscriptions/listen`
    /// slot, which has none: its holder would await a stream end that is never
    /// coming.
    #[inline]
    // Its only caller is the client's receive loop; a server-only build has no
    // receive loop to stop.
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) fn abandon_all(&self) {
        self.pending.clear();
    }

    /// Takes a [`Response`] and completes the request if it's still pending
    #[inline]
    pub(crate) fn complete(&self, resp: Response) {
        if let Some(handle) = self.pop(&resp.full_id()) {
            handle.send(resp)
        }
    }
}

/// Releases a request's slot when the wait for its response ends, however it
/// ends.
///
/// The wait can end without any of its own code running: a caller that drops
/// the future (an outer `timeout`, a lost `select!` branch) stops it at its
/// last suspension point. Without this the slot would stay queued for good --
/// the queue keeps no deadlines -- and with requests sent concurrently over a
/// shared client, a caller giving up on one is ordinary, not rare.
///
/// Releasing a slot the response already completed is a no-op, and so is
/// releasing one a later push under the same id has replaced: that slot is
/// someone else's wait. An answer that arrives after the slot is gone finds no
/// waiter and is dropped.
///
/// It borrows the queue's map for as long as the wait lasts and owns its id,
/// so it can travel with whatever awaits the response: a batch hands each
/// request's guard to the future collecting that request's reply. Its
/// envelopes have gone into the batch by then, so there is no id left to
/// borrow.
///
/// The HTTP server's `PendingSlot` guards a different map: the transport's
/// POST-to-reply routes, which it fills itself and can hand over to a streamed
/// body. This one guards an entry [`RequestQueue::push_guarded`] made and
/// never transfers.
pub(crate) struct QueuedRequestGuard<'a> {
    pending: &'a DashMap<RequestId, RequestHandle>,
    id: RequestId,
    slot: u64,
}

impl QueuedRequestGuard<'_> {
    /// The id of the request whose slot this guards.
    #[inline]
    #[cfg(feature = "client")]
    pub(crate) fn id(&self) -> &RequestId {
        &self.id
    }
}

impl Drop for QueuedRequestGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        let slot = self.slot;
        self.pending
            .remove_if(&self.id, |_, handle| handle.slot == slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::time::{Duration, timeout};

    #[test]
    fn it_pushes_and_pops_request() {
        let queue = RequestQueue::default();
        let id = RequestId::Number(1);

        let receiver = queue.push(&id);
        let handle = queue.pop(&id);

        assert!(handle.is_some(), "Expected handle to exist");
        assert!(
            queue.pop(&id).is_none(),
            "Handle should be removed after pop"
        );

        drop(receiver); // Avoid warning for unused receiver
    }

    #[tokio::test]
    async fn it_sends_and_receives() {
        let queue = RequestQueue::default();
        let id = RequestId::Number(1);

        let receiver = queue.push(&id);
        let handle = queue.pop(&id).expect("Should have handle");

        let expected = Response::success(id, json!({ "content": "done" }));
        handle.send(expected.clone());
        let Response::Ok(expected) = expected else {
            unreachable!()
        };

        let Response::Ok(actual) = timeout(Duration::from_secs(1), receiver)
            .await
            .expect("Receiver should complete")
            .expect("Sender should send")
        else {
            unreachable!()
        };

        assert_eq!(actual.result, expected.result);
        assert_eq!(actual.id, expected.id);
    }

    #[tokio::test]
    async fn it_sends_response_if_pending() {
        let queue = RequestQueue::default();
        let id = RequestId::Number(1);

        let receiver = queue.push(&id);

        let response = Response::success(id, json!({ "content": "done" }));
        queue.complete(response.clone());

        let Response::Ok(response) = response else {
            unreachable!()
        };

        let Response::Ok(actual) = timeout(Duration::from_secs(1), receiver)
            .await
            .expect("Should receive within timeout")
            .expect("Should receive response")
        else {
            unreachable!()
        };

        assert_eq!(actual.result, response.result);
    }

    #[test]
    fn it_does_nothing_if_not_pending() {
        let queue = RequestQueue::default();
        let id = RequestId::Number(1);

        let response = Response::success(id, json!({ "content": "done" }));

        // No push before complete
        queue.complete(response);

        // Nothing to assert really, just verifying it doesn't panic or error
    }

    /// Completing one slot leaves the others as they were.
    #[tokio::test]
    async fn completing_one_slot_leaves_the_others_open() {
        let queue = RequestQueue::default();
        let first = RequestId::Number(1);
        let second = RequestId::Number(2);

        let mut waiting = queue.push(&first);
        let answered = queue.push(&second);

        queue.complete(Response::success(second, json!({ "content": "done" })));

        assert!(
            timeout(Duration::from_secs(1), answered).await.is_ok(),
            "the answered slot resolves"
        );
        assert!(
            matches!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "the other is still waiting"
        );
        assert_eq!(queue.len(), 1);
    }

    /// A guard releases its own slot only. A slot under the same id that a
    /// later push made -- two waits of one task share its id -- is someone
    /// else's wait, and stays.
    #[tokio::test]
    async fn a_guard_leaves_a_later_slot_under_its_id_alone() {
        let queue = RequestQueue::default();
        let id = RequestId::Number(1);

        // Replaced and then released, the way an overwritten wait ends: its
        // sender is gone, so it fails at once.
        let (first, first_slot) = queue.push_guarded(&id);
        let (second, second_slot) = queue.push_guarded(&id);
        assert!(first.await.is_err(), "the first wait was replaced");
        drop(first_slot);
        assert_eq!(queue.len(), 1, "the second slot is still there");

        queue.complete(Response::success(id.clone(), json!({ "content": "done" })));
        assert!(
            timeout(Duration::from_secs(1), second)
                .await
                .expect("answered")
                .is_ok(),
            "and the second wait gets its answer"
        );

        // A guard whose slot was completed has nothing left to release, and a
        // slot pushed after the completion is not its to take either.
        let _third = queue.push(&id);
        drop(second_slot);
        assert_eq!(queue.len(), 1, "a slot pushed after it stays as well");
    }

    /// The guard releases its slot however the wait ends, and an answer that
    /// arrives after that finds no one to give it to.
    #[tokio::test]
    async fn a_guard_releases_its_slot_when_the_wait_is_given_up() {
        let queue = RequestQueue::default();
        let id = RequestId::Number(1);

        let wait = async {
            let (receiver, _slot) = queue.push_guarded(&id);
            receiver.await
        };
        assert!(
            timeout(Duration::from_millis(10), wait).await.is_err(),
            "no answer, so the wait is given up"
        );
        assert_eq!(queue.len(), 0, "and its slot with it");

        queue.complete(Response::success(id, json!({ "content": "late" })));
        assert_eq!(queue.len(), 0);
    }
}
