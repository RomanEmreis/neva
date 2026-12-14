//! Transport protocols and utilities for communicating between server and client

use crate::error::{Error, ErrorCode};
use crate::types::Message;
use std::future::Future;
use tokio_util::sync::CancellationToken;

#[cfg(feature = "http-server")]
pub use http::{
    EventId, HttpContext, HttpEngine, HttpRequest, HttpResponse, HttpServer, StreamResponse,
    handlers,
};

#[cfg(feature = "http-server")]
#[allow(deprecated)]
pub use http::SseResponse;

#[cfg(feature = "server")]
pub(crate) use stdio::StdIoServer;

#[cfg(feature = "http-client")]
pub(crate) use http::HttpClient;
#[cfg(feature = "client")]
pub(crate) use stdio::StdIoClient;

pub(crate) mod drain;
#[cfg(any(feature = "http-server", feature = "http-client"))]
pub mod http;
pub(crate) mod stdio;

pub(crate) use drain::{DrainGuard, DrainSignal};

/// Describes a sender that can send messages to a client
pub(crate) trait Sender {
    /// Sends messages to a client
    fn send(&self, resp: Message) -> impl Future<Output = Result<(), Error>>;
}

/// Describes a receiver that can receive messages from a client
pub(crate) trait Receiver {
    /// Receives messages from a client
    fn recv(&mut self) -> impl Future<Output = Result<Message, Error>>;
}

/// What a transport hands back when it starts: the signal that stops it, and
/// the signal that says it has stopped.
///
/// The two are deliberately separate. Cancelling the token is a request the
/// writers observe; they answer it by draining whatever is already queued and
/// only then dropping their [`DrainGuard`], which is what completes
/// [`drained`](Self::drained). Joining the second to `App::run` returning is
/// what keeps a runtime dropped right after it from aborting the drain -- see
/// [`drain`] for the whole story.
#[derive(Debug)]
pub(crate) struct TransportHandle {
    /// Cancelling this asks the transport to stop.
    pub(crate) token: CancellationToken,
    /// Completes once every writer has drained what was queued and exited.
    ///
    /// Joined by the server, in `App::run`. A client transport carries the
    /// signal all the same -- the stdio writer is one piece of code for both
    /// roles -- but nothing on that side waits on it yet, so the field is
    /// write-only in a client-only build.
    #[cfg_attr(not(feature = "server"), allow(dead_code))]
    pub(crate) drained: DrainSignal,
}

impl TransportHandle {
    /// Pairs a transport's cancellation token with the drain signal its
    /// writers raise.
    #[inline]
    pub(crate) fn new(token: CancellationToken, drained: DrainSignal) -> Self {
        Self { token, drained }
    }

    /// A handle for a transport with no writers of its own to wait for: the
    /// drain signal is complete from the start, so awaiting it costs nothing.
    ///
    /// Only the HTTP client hands one back: its outbound messages are written
    /// by the connection task, which owns its own teardown. The other two
    /// callers were failures pretending to be starts -- a server that never
    /// bound, and `TransportProto::None`, which is what let a transport-less
    /// client get as far as its first send; see
    /// [`TransportProto::not_configured`].
    #[cfg(feature = "http-client")]
    #[inline]
    pub(crate) fn detached(token: CancellationToken) -> Self {
        Self::new(token, DrainSignal::ready())
    }
}

/// Describes a transport protocol for communicating between server and client
pub(crate) trait Transport {
    type Sender: Sender;
    type Receiver: Receiver;

    /// Starts the server with the current transport protocol
    fn start(&mut self) -> Result<TransportHandle, Error>;

    /// Splits transport into [`Sender`] and [`Receiver`] that can be used in a different threads
    fn split(self) -> (Self::Sender, Self::Receiver);
}

/// Holds all supported transport protocols
pub(crate) enum TransportProto {
    None,
    #[cfg(feature = "client")]
    StdioClient(StdIoClient),
    #[cfg(feature = "server")]
    StdIoServer(StdIoServer),
    #[cfg(feature = "http-server")]
    HttpServer(Box<dyn http::core::engine::HttpTransport>),
    #[cfg(feature = "http-client")]
    HttpClient(Box<HttpClient>),
    //Ws(Websocket),
    // add more options here...
}

#[derive(Clone)]
pub(crate) enum TransportProtoSender {
    None,
    Stdio(stdio::StdIoSender),
    #[cfg(any(feature = "http-server", feature = "http-client"))]
    Http(http::HttpSender),
    /// Batch-scoped sender that routes `Message::Response` items into an in-memory
    /// collection and forwards everything else (server-initiated requests,
    /// notifications) straight to the real transport.
    #[cfg(feature = "server")]
    BatchCollect {
        /// The underlying transport sender for non-response messages.
        ///
        /// `Arc` makes cloning this sender cheap; `Sender::send` takes `&self`,
        /// so concurrent handlers in the batch share it without a lock.
        real_sender: std::sync::Arc<TransportProtoSender>,
        /// Accumulated response envelopes to be bundled into the batch reply.
        ///
        /// `std::sync::Mutex` is intentional: the lock is never held across an
        /// `.await` (lock -> push -> unlock, then `Ok(())`), so the lighter
        /// synchronous mutex is the right tool here.
        responses: std::sync::Arc<std::sync::Mutex<Vec<crate::types::MessageEnvelope>>>,
    },
    /// The sender of one in-process call, made by the svir bridge: the answer
    /// is kept for the caller, and there is no peer for anything else. A
    /// request for input is refused at once rather than left to time out, and
    /// a notification goes nowhere.
    #[cfg(all(feature = "server", feature = "svir"))]
    InProcess(std::sync::Arc<std::sync::Mutex<Option<crate::types::Response>>>),
}

pub(crate) enum TransportProtoReceiver {
    None,
    Stdio(stdio::StdIoReceiver),
    #[cfg(any(feature = "http-server", feature = "http-client"))]
    Http(http::HttpReceiver),
}

impl TransportProto {
    /// The error every [`TransportProto::None`] path reports: a client or a
    /// server that was never given a transport.
    ///
    /// One constructor, because the three places that can notice a missing
    /// transport are steps apart and only the first of them -- `start` -- can
    /// name the cause while the caller is still in `connect`/`run`. Before
    /// <https://github.com/RomanEmreis/neva/issues/131> `start` answered `Ok`
    /// with a detached handle, so the omission surfaced from the first `send`
    /// instead, and a configuration mistake read as a send failure.
    #[inline]
    pub(crate) fn not_configured() -> Error {
        Error::new(
            ErrorCode::InternalError,
            "Transport protocol must be specified: configure one with `with_stdio` or `with_http`",
        )
    }
}

impl Default for TransportProto {
    #[inline]
    fn default() -> Self {
        TransportProto::None
    }
}

#[cfg(feature = "http-server")]
impl TransportProto {
    /// The gate an HTTP server checks scopes at before it dispatches a
    /// request, or `None` for any other transport -- see
    /// [`ScopeGate`](http::core::auth::ScopeGate).
    #[inline]
    pub(crate) fn scope_gate(&self) -> Option<http::core::auth::ScopeGate> {
        match self {
            TransportProto::HttpServer(http) => Some(http.scope_gate()),
            _ => None,
        }
    }
}

impl TransportProtoSender {
    /// The queue this transport writes out, when it is one stream for every
    /// request: stdio's. `None` for a transport that gives each request a
    /// stream of its own (HTTP), and for one with no peer to write to.
    ///
    /// A batch's sender answers for the transport behind it.
    #[cfg(all(feature = "server", feature = "tracing", not(feature = "legacy-spec")))]
    pub(crate) fn outbound_queue(&self) -> Option<tokio::sync::mpsc::Sender<Message>> {
        match self {
            TransportProtoSender::Stdio(stdio) => Some(stdio.queue()),
            TransportProtoSender::BatchCollect { real_sender, .. } => real_sender.outbound_queue(),
            _ => None,
        }
    }
}

impl Sender for TransportProtoSender {
    #[inline]
    async fn send(&self, resp: Message) -> Result<(), Error> {
        match self {
            TransportProtoSender::Stdio(stdio) => stdio.send(resp).await,
            #[cfg(any(feature = "http-server", feature = "http-client"))]
            TransportProtoSender::Http(http) => http.send(resp).await,
            TransportProtoSender::None => Err(TransportProto::not_configured()),
            #[cfg(feature = "server")]
            TransportProtoSender::BatchCollect {
                real_sender,
                responses,
            } => match resp {
                Message::Response(response) => {
                    if let Ok(mut guard) = responses.lock() {
                        guard.push(crate::types::MessageEnvelope::Response(response));
                    }
                    Ok(())
                }
                other => Box::pin(real_sender.send(other)).await,
            },
            #[cfg(all(feature = "server", feature = "svir"))]
            TransportProtoSender::InProcess(answer) => match resp {
                Message::Response(response) => {
                    if let Ok(mut slot) = answer.lock() {
                        *slot = Some(response);
                    }
                    Ok(())
                }
                Message::Request(_) => Err(Error::new(
                    ErrorCode::InvalidRequest,
                    "The tool was called in-process, without an MCP session to ask \
                     its caller over: elicitation, sampling and roots need one",
                )),
                _ => Ok(()),
            },
        }
    }
}

impl Receiver for TransportProtoReceiver {
    #[inline]
    async fn recv(&mut self) -> Result<Message, Error> {
        match self {
            TransportProtoReceiver::Stdio(stdio) => stdio.recv().await,
            #[cfg(any(feature = "http-server", feature = "http-client"))]
            TransportProtoReceiver::Http(http) => http.recv().await,
            TransportProtoReceiver::None => Err(TransportProto::not_configured()),
        }
    }
}

impl Transport for TransportProto {
    type Sender = TransportProtoSender;
    type Receiver = TransportProtoReceiver;

    #[inline]
    fn start(&mut self) -> Result<TransportHandle, Error> {
        match self {
            #[cfg(feature = "server")]
            TransportProto::StdIoServer(stdio) => stdio.start(),
            #[cfg(feature = "client")]
            TransportProto::StdioClient(stdio) => stdio.start(),
            #[cfg(feature = "http-server")]
            TransportProto::HttpServer(http) => http.start(),
            #[cfg(feature = "http-client")]
            TransportProto::HttpClient(http) => http.start(),
            TransportProto::None => Err(Self::not_configured()),
        }
    }

    fn split(self) -> (Self::Sender, Self::Receiver) {
        match self {
            #[cfg(feature = "server")]
            TransportProto::StdIoServer(stdio) => {
                let (tx, rx) = stdio.split();
                (
                    TransportProtoSender::Stdio(tx),
                    TransportProtoReceiver::Stdio(rx),
                )
            }
            #[cfg(feature = "http-server")]
            TransportProto::HttpServer(http) => {
                let (tx, rx) = http.split_into_proto();
                (
                    TransportProtoSender::Http(tx),
                    TransportProtoReceiver::Http(rx),
                )
            }
            #[cfg(feature = "client")]
            TransportProto::StdioClient(stdio) => {
                let (tx, rx) = stdio.split();
                (
                    TransportProtoSender::Stdio(tx),
                    TransportProtoReceiver::Stdio(rx),
                )
            }
            #[cfg(feature = "http-client")]
            TransportProto::HttpClient(http) => {
                let (tx, rx) = http.split();
                (
                    TransportProtoSender::Http(tx),
                    TransportProtoReceiver::Http(rx),
                )
            }
            TransportProto::None => (TransportProtoSender::None, TransportProtoReceiver::None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// <https://github.com/RomanEmreis/neva/issues/131>: a client or a server
    /// that was never given a transport is told so by `start`, the one step
    /// that can still name the cause. This used to answer `Ok` with a detached
    /// handle, so the omission was first noticed by a send two steps later --
    /// and a configuration mistake reached the caller as a send failure.
    #[test]
    fn starting_a_missing_transport_reports_the_configuration() {
        let mut proto = TransportProto::None;

        let Err(err) = proto.start() else {
            panic!("a transport that was never configured cannot start");
        };
        assert!(
            err.to_string()
                .contains("Transport protocol must be specified"),
            "the error names the missing configuration, got: {err}"
        );
    }

    /// One message wherever a missing transport is noticed: the send half is
    /// unreachable now that `start` refuses first, but it is the fallback for
    /// anything that reaches a `None` sender by another route.
    #[tokio::test]
    async fn a_none_sender_reports_the_same_error_as_start() {
        let sender = TransportProtoSender::None;
        let mut receiver = TransportProtoReceiver::None;
        let expected = TransportProto::not_configured().to_string();

        let send = sender
            .send(Message::Request(crate::types::Request::new(
                None, "ping", None::<()>,
            )))
            .await
            .err()
            .map(|err| err.to_string());
        let recv = receiver.recv().await.err().map(|err| err.to_string());

        assert_eq!(send.as_deref(), Some(expected.as_str()));
        assert_eq!(recv.as_deref(), Some(expected.as_str()));
    }
}
