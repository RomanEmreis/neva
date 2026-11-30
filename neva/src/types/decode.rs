//! Reading a JSON-RPC message in one pass.
//!
//! [`Message`], [`MessageEnvelope`] and [`Response`] used to derive
//! `Deserialize` as `#[serde(untagged)]` enums. serde implements that by
//! buffering the whole input and then trying each variant against the buffer
//! in declaration order, so every inbound message paid for the buffer, and a
//! notification was built twice: once as the [`Request`] it then failed to be
//! for want of an `id`. A batch went through a `Value` per item on top. Here
//! each member of the object is read once, and the variant is picked from
//! which members are present (#140).
//!
//! # The pick
//!
//! It is the derive's, rule for rule. A variant takes the object when every
//! member it has is present, or may be absent, and holds a value of its type;
//! the members it does not have are ignored; and the variants are tried in the
//! order they were declared: request, success, error, notification. So:
//!
//! - `jsonrpc` must be a string, but which string is not checked;
//! - an `id` of `null` is a request's id, [`RequestId::Null`];
//! - an object with both `method` and `result` is a request if its `id` can be
//!   one, and a response otherwise;
//! - a request whose `id` is of no id type -- `true`, `1.5`, an object --
//!   reads as a notification, which has no `id` to object to;
//! - a response that leaves its `id` out gets the shared `"(no id)"`,
//!   [`RequestId::default`];
//! - a member named twice rules out every variant that has that member, the
//!   derive's "duplicate field". Not inside a batch: its items were read into a
//!   `Value` first, where the last one won, and they still read that way.
//!
//! The one deliberate difference: an array is never read as a struct. The
//! derive took `["2.0", 1, "ping", null]` for a request, member by position;
//! here an array at the top is a batch, and an array where a message or an
//! `error` object belongs is neither.
//!
//! # The failure
//!
//! How a malformed message fails is kept as well, because the transports route
//! on it. HTTP answers a syntax or EOF error with `ParseError` and any other
//! with `InvalidRequest`; stdio re-reads a line that fails, to tell broken JSON
//! from a malformed message. The buffer parsed the whole input before any
//! variant was tried, so broken JSON anywhere was a syntax error, even after a
//! mistyped member. To keep that, a member of the wrong type is noted rather
//! than failed on, the decision waits for the end of the object, and a value
//! nothing needs is still read through, not skipped (see [`Skip`]).

use crate::error::{Error, ErrorCode};
use crate::types::notification::Notification;
use crate::types::response::{ErrorDetails, ErrorResponse, OkResponse};
use crate::types::{Message, MessageBatch, MessageEnvelope, Request, RequestId, Response};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

#[cfg(feature = "http-server")]
use http::HeaderMap;

/// Why an object read as a message is not one.
const NOT_A_MESSAGE: &str = "not a JSON-RPC request, response or notification";

/// Why an object read as a response is not one.
const NOT_A_RESPONSE: &str = "not a JSON-RPC response";

/// Why an empty array is not a batch.
const EMPTY_BATCH: &str = "JSON-RPC batch array must not be empty";

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(MessageVisitor)
    }
}

impl<'de> Deserialize<'de> for MessageEnvelope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(EnvelopeVisitor)
    }
}

impl<'de> Deserialize<'de> for Response {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ResponseVisitor)
    }
}

impl<'de> Deserialize<'de> for MessageBatch {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(BatchVisitor)
    }
}

/// A message: one object, or a batch of them.
struct MessageVisitor;

impl<'de> Visitor<'de> for MessageVisitor {
    type Value = Message;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC message object or batch array")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Message, A::Error> {
        EnvelopeVisitor.visit_map(map).map(Message::from)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Message, A::Error> {
        BatchVisitor.visit_seq(seq).map(Message::Batch)
    }
}

/// One message object.
struct EnvelopeVisitor;

impl<'de> Visitor<'de> for EnvelopeVisitor {
    type Value = MessageEnvelope;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC message object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<MessageEnvelope, A::Error> {
        Members::from_map(map)?
            .decide(Repeats::Disqualify)
            .ok_or_else(|| de::Error::custom(NOT_A_MESSAGE))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<MessageEnvelope, A::Error> {
        not_an_object(seq, &self)
    }
}

/// One response object.
struct ResponseVisitor;

impl<'de> Visitor<'de> for ResponseVisitor {
    type Value = Response;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC response object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Response, A::Error> {
        Members::from_map(map)?
            .decide_response(Repeats::Disqualify)
            .ok_or_else(|| de::Error::custom(NOT_A_RESPONSE))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Response, A::Error> {
        not_an_object(seq, &self)
    }
}

/// Rejects an array where one object belongs, once it has been read through:
/// broken JSON further on in it is a syntax error, not this.
fn not_an_object<'de, A: SeqAccess<'de>, T>(
    seq: A,
    expected: &dyn de::Expected,
) -> Result<T, A::Error> {
    drain_seq(seq)?;
    Err(de::Error::invalid_type(de::Unexpected::Seq, expected))
}

/// A batch: a non-empty array, every item of which is answered for itself.
///
/// JSON-RPC 2.0 section 6 wants an `InvalidRequest` per malformed item, not a
/// failed batch, so an item that is not a message becomes that response, under
/// the id it carried when one can be read and `null` when not (section 5.1).
/// Only broken JSON fails the whole array.
struct BatchVisitor;

impl<'de> Visitor<'de> for BatchVisitor {
    type Value = MessageBatch;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC batch array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MessageBatch, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Object<Members>>()? {
            items.push(match item {
                Object::Is(members) => members.into_batch_item(),
                Object::Not => invalid_request(RequestId::Null),
            });
        }
        MessageBatch::new(items).map_err(|_| de::Error::custom(EMPTY_BATCH))
    }
}

/// The answer to a batch item that is not a message.
fn invalid_request(id: RequestId) -> MessageEnvelope {
    MessageEnvelope::Response(Response::error(
        id,
        Error::new(ErrorCode::InvalidRequest, "Invalid Request"),
    ))
}

/// What a member named twice does to the variants that have it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Repeats {
    /// Rules them out: the derive's "duplicate field", which every message
    /// read off the wire as a whole got.
    Disqualify,
    /// Nothing; the last one wins. What a batch item got, having been read
    /// into a `Value` before it was read as a message.
    LastWins,
}

/// Which variant a message object is.
#[derive(Clone, Copy)]
enum Shape {
    Request,
    Response(Outcome),
    Notification,
}

/// Which variant a response object is.
#[derive(Clone, Copy)]
enum Outcome {
    Success,
    Failure,
}

/// The members a message is told apart by, each read once.
///
/// A member that is absent and one of the wrong type both read as `None`;
/// [`Seen`] tells the two apart where that matters.
#[derive(Default)]
struct Members {
    seen: Seen,
    jsonrpc: Option<String>,
    id: Option<RequestId>,
    method: Option<String>,
    /// `None` when absent or `null`, which the derive did not tell apart
    /// either.
    params: Option<Value>,
    /// `Some` even when `null`: a `null` result is still a result.
    result: Option<Value>,
    error: Option<ErrorDetails>,
}

impl FromMap for Members {
    fn from_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<Self, A::Error> {
        let mut members = Members::default();
        while let Some(key) = map.next_key::<Key>()? {
            match key {
                Key::Jsonrpc => members.jsonrpc = map.next_value::<Scalar<'de>>()?.into_string(),
                Key::Id => members.id = map.next_value::<Scalar<'de>>()?.into_id(),
                Key::Method => members.method = map.next_value::<Scalar<'de>>()?.into_string(),
                Key::Params => members.params = map.next_value()?,
                Key::Result => members.result = Some(map.next_value()?),
                Key::Error => match map.next_value::<Object<ErrorFields>>()? {
                    Object::Is(fields) => {
                        members.error = fields.details;
                        // A member named twice inside `error` was a "duplicate
                        // field" of the same one variant.
                        if fields.seen.any_repeated() {
                            members.seen.repeat(Key::Error.bit());
                        }
                    }
                    Object::Not => members.error = None,
                },
                Key::Other => {
                    map.next_value::<Skip>()?;
                    continue;
                }
            }
            members.seen.note(key.bit());
        }
        Ok(members)
    }
}

impl Members {
    /// Whether `key` is in no variant's way: it was named once, or a repeat
    /// does not count.
    fn stands(&self, key: Key, repeats: Repeats) -> bool {
        repeats == Repeats::LastWins || !self.seen.repeated(key.bit())
    }

    /// The first variant, in declaration order, that has every member it
    /// needs.
    fn pick(&self, repeats: Repeats) -> Option<Shape> {
        let stands = |key| self.stands(key, repeats);
        let jsonrpc = self.jsonrpc.is_some() && stands(Key::Jsonrpc);
        // `params` may be absent, but may not be named twice.
        let method = self.method.is_some() && stands(Key::Method) && stands(Key::Params);
        if jsonrpc && method && self.id.is_some() && stands(Key::Id) {
            return Some(Shape::Request);
        }
        if let Some(outcome) = self.pick_response(repeats) {
            return Some(Shape::Response(outcome));
        }
        (jsonrpc && method).then_some(Shape::Notification)
    }

    /// Which response these members are, if they are one: a success before a
    /// failure.
    fn pick_response(&self, repeats: Repeats) -> Option<Outcome> {
        let stands = |key| self.stands(key, repeats);
        let jsonrpc = self.jsonrpc.is_some() && stands(Key::Jsonrpc);
        // A response may leave its `id` out, but one it does state must be an
        // id.
        let id = !self.seen.has(Key::Id.bit()) || (self.id.is_some() && stands(Key::Id));
        if !(jsonrpc && id) {
            None
        } else if self.result.is_some() && stands(Key::Result) {
            Some(Outcome::Success)
        } else if self.error.is_some() && stands(Key::Error) {
            Some(Outcome::Failure)
        } else {
            None
        }
    }

    /// The message these members are, if they are one.
    fn decide(self, repeats: Repeats) -> Option<MessageEnvelope> {
        match self.pick(repeats)? {
            Shape::Request => self.into_request().map(MessageEnvelope::Request),
            Shape::Response(outcome) => self.into_response(outcome).map(MessageEnvelope::Response),
            Shape::Notification => self.into_notification().map(MessageEnvelope::Notification),
        }
    }

    /// The response these members are, if they are one.
    fn decide_response(self, repeats: Repeats) -> Option<Response> {
        let outcome = self.pick_response(repeats)?;
        self.into_response(outcome)
    }

    /// The message a batch item is, or the `InvalidRequest` it is owed.
    fn into_batch_item(self) -> MessageEnvelope {
        // Taken before the members are spent: the id that answer goes under.
        let id = self.id.clone().unwrap_or(RequestId::Null);
        self.decide(Repeats::LastWins)
            .unwrap_or_else(|| invalid_request(id))
    }

    fn into_request(self) -> Option<Request> {
        Some(Request {
            jsonrpc: self.jsonrpc?,
            id: self.id?,
            method: self.method?,
            params: self.params,
            session_id: None,
            #[cfg(feature = "http-server")]
            headers: HeaderMap::new(),
            #[cfg(feature = "http-server")]
            claims: None,
        })
    }

    fn into_response(self, outcome: Outcome) -> Option<Response> {
        let jsonrpc = self.jsonrpc?;
        // Left out, the id is the shared "(no id)": the derive's
        // `#[serde(default)]`.
        let id = self.id.unwrap_or_default();
        Some(match outcome {
            Outcome::Success => Response::Ok(OkResponse {
                jsonrpc,
                id,
                result: self.result?,
                session_id: None,
                #[cfg(feature = "http-server")]
                headers: HeaderMap::new(),
            }),
            Outcome::Failure => Response::Err(ErrorResponse {
                jsonrpc,
                id,
                error: self.error?,
                session_id: None,
                #[cfg(feature = "http-server")]
                headers: HeaderMap::new(),
            }),
        })
    }

    fn into_notification(self) -> Option<Notification> {
        Some(Notification {
            jsonrpc: self.jsonrpc?,
            method: self.method?,
            params: self.params,
            session_id: None,
        })
    }
}

/// The members of an `error` object, read the way [`ErrorDetails`]' derive
/// reads them.
struct ErrorFields {
    /// `None` when `code` or `message` is absent or of the wrong type.
    details: Option<ErrorDetails>,
    seen: Seen,
}

impl FromMap for ErrorFields {
    fn from_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<Self, A::Error> {
        let (mut code, mut message, mut data) = (None, None, None);
        let mut seen = Seen::default();
        while let Some(key) = map.next_key::<ErrorKey>()? {
            match key {
                ErrorKey::Code => code = map.next_value::<Scalar<'de>>()?.into_code(),
                ErrorKey::Message => message = map.next_value::<Scalar<'de>>()?.into_string(),
                ErrorKey::Data => data = map.next_value()?,
                ErrorKey::Other => {
                    map.next_value::<Skip>()?;
                    continue;
                }
            }
            seen.note(key.bit());
        }
        let details = code.zip(message).map(|(code, message)| ErrorDetails {
            code,
            message,
            data,
        });
        Ok(Self { details, seen })
    }
}

/// Which members of an object were named, and which more than once.
#[derive(Clone, Copy, Default)]
struct Seen {
    once: u8,
    twice: u8,
}

impl Seen {
    fn note(&mut self, bit: u8) {
        self.twice |= self.once & bit;
        self.once |= bit;
    }

    fn repeat(&mut self, bit: u8) {
        self.twice |= bit;
    }

    fn has(self, bit: u8) -> bool {
        self.once & bit != 0
    }

    fn repeated(self, bit: u8) -> bool {
        self.twice & bit != 0
    }

    fn any_repeated(self) -> bool {
        self.twice != 0
    }
}

/// The members of a message object, by name.
#[derive(Clone, Copy)]
enum Key {
    Jsonrpc,
    Id,
    Method,
    Params,
    Result,
    Error,
    Other,
}

impl Key {
    fn of(name: &str) -> Self {
        match name {
            "jsonrpc" => Key::Jsonrpc,
            "id" => Key::Id,
            "method" => Key::Method,
            "params" => Key::Params,
            "result" => Key::Result,
            "error" => Key::Error,
            _ => Key::Other,
        }
    }

    /// This member's bit in [`Seen`].
    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_identifier(NameVisitor(Key::of))
    }
}

/// The members of an `error` object, by name.
#[derive(Clone, Copy)]
enum ErrorKey {
    Code,
    Message,
    Data,
    Other,
}

impl ErrorKey {
    fn of(name: &str) -> Self {
        match name {
            "code" => ErrorKey::Code,
            "message" => ErrorKey::Message,
            "data" => ErrorKey::Data,
            _ => ErrorKey::Other,
        }
    }

    /// This member's bit in [`Seen`].
    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

impl<'de> Deserialize<'de> for ErrorKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_identifier(NameVisitor(ErrorKey::of))
    }
}

/// Matches a member name without allocating it.
struct NameVisitor<K>(fn(&str) -> K);

impl<K> Visitor<'_> for NameVisitor<K> {
    type Value = K;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a member name")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<K, E> {
        Ok((self.0)(v))
    }
}

/// A member that ought to be a string, an integer or `null`, read without
/// failing when it is something else.
///
/// What it is turned into is decided by the same rules the member's own type
/// would apply: `jsonrpc`, `method` and `message` are strings, `id` is a
/// [`RequestId`], `code` an [`ErrorCode`].
enum Scalar<'de> {
    Null,
    Int(i64),
    UInt(u64),
    Str(Cow<'de, str>),
    /// A float, a boolean, an array or an object: read to its end, and kept
    /// as the fact that it was none of the above.
    Other,
}

impl Scalar<'_> {
    fn into_string(self) -> Option<String> {
        match self {
            Scalar::Str(s) => Some(s.into_owned()),
            _ => None,
        }
    }

    /// The id this value is, read the way [`RequestId`]'s `Deserialize` reads
    /// one: `null`, an integer (a `u64` past `i64::MAX` wraps), or a string.
    fn into_id(self) -> Option<RequestId> {
        match self {
            Scalar::Null => Some(RequestId::Null),
            Scalar::Int(n) => Some(RequestId::Number(n)),
            Scalar::UInt(n) => Some(RequestId::Number(n as i64)),
            Scalar::Str(s) => Some(RequestId::from_wire(&s)),
            Scalar::Other => None,
        }
    }

    /// The error code this value is, read the way [`ErrorCode`]'s
    /// `Deserialize` reads one: an integer that fits an `i32`.
    fn into_code(self) -> Option<ErrorCode> {
        let code = match self {
            Scalar::Int(n) => i32::try_from(n).ok(),
            Scalar::UInt(n) => i32::try_from(n).ok(),
            _ => None,
        };
        code.map(ErrorCode::from)
    }
}

impl<'de> Deserialize<'de> for Scalar<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ScalarVisitor)
    }
}

struct ScalarVisitor;

impl<'de> Visitor<'de> for ScalarVisitor {
    type Value = Scalar<'de>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Scalar::Null)
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Scalar::Int(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Scalar::UInt(v))
    }

    fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(Scalar::Str(Cow::Borrowed(v)))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Scalar::Str(Cow::Owned(v.to_owned())))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(Scalar::Str(Cow::Owned(v)))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Scalar::Other)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Scalar::Other)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        drain_seq(seq).map(|()| Scalar::Other)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        drain_map(map).map(|()| Scalar::Other)
    }
}

/// Reads an object's members into `Self`.
trait FromMap: Sized {
    fn from_map<'de, A: MapAccess<'de>>(map: A) -> Result<Self, A::Error>;
}

/// An object `T` reads, or any other value, read to its end and set aside.
enum Object<T> {
    Is(T),
    Not,
}

impl<'de, T: FromMap> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ObjectVisitor(PhantomData))
    }
}

struct ObjectVisitor<T>(PhantomData<T>);

impl<'de, T: FromMap> Visitor<'de> for ObjectVisitor<T> {
    type Value = Object<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        T::from_map(map).map(Object::Is)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        drain_seq(seq).map(|()| Object::Not)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Object::Not)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Object::Not)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(Object::Not)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(Object::Not)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Object::Not)
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(Object::Not)
    }
}

/// A value of any shape, read to its end and dropped.
///
/// Read with `deserialize_any`, not skipped with [`de::IgnoredAny`]: serde_json
/// skips an ignored string without checking its UTF-8 or its escapes, and an
/// ignored number without checking its range. The buffer this decoder
/// replaced built every value, so each of those failed the parse as a syntax
/// error, and reading through keeps it so. Members nobody knows are rare;
/// the messages that matter pay nothing for it.
struct Skip;

impl<'de> Deserialize<'de> for Skip {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SkipVisitor)
    }
}

struct SkipVisitor;

impl<'de> Visitor<'de> for SkipVisitor {
    type Value = Skip;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Skip, E> {
        Ok(Skip)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Skip, E> {
        Ok(Skip)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Skip, E> {
        Ok(Skip)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Skip, E> {
        Ok(Skip)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Skip, E> {
        Ok(Skip)
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Skip, E> {
        Ok(Skip)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Skip, A::Error> {
        drain_seq(seq).map(|()| Skip)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Skip, A::Error> {
        drain_map(map).map(|()| Skip)
    }
}

/// Reads the rest of an array through.
fn drain_seq<'de, A: SeqAccess<'de>>(mut seq: A) -> Result<(), A::Error> {
    while seq.next_element::<Skip>()?.is_some() {}
    Ok(())
}

/// Reads the rest of an object through.
fn drain_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<(), A::Error> {
    while map.next_entry::<Skip, Skip>()?.is_some() {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::error::Category;
    use serde_json::json;

    /// The decoder this one replaced, kept as the reference it is held to: the
    /// `#[serde(untagged)]` derives, and a batch that read every item through a
    /// `Value` first.
    mod untagged {
        use crate::error::{Error, ErrorCode};
        use crate::types::notification::Notification;
        use crate::types::response::{ErrorResponse, OkResponse};
        use crate::types::{MessageEnvelope, Request, RequestId};
        use serde::Deserialize;

        #[derive(Deserialize)]
        #[serde(untagged)]
        pub(super) enum Response {
            Ok(OkResponse),
            Err(ErrorResponse),
        }

        #[derive(Deserialize)]
        #[serde(untagged)]
        pub(super) enum Envelope {
            Request(Request),
            Response(Response),
            Notification(Notification),
        }

        #[derive(Deserialize)]
        #[serde(untagged)]
        pub(super) enum Message {
            Request(Request),
            Response(Response),
            Notification(Notification),
            Batch(Batch),
        }

        pub(super) struct Batch(pub(super) Vec<MessageEnvelope>);

        impl<'de> Deserialize<'de> for Batch {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = Vec::<serde_json::Value>::deserialize(deserializer)?;
                if raw.is_empty() {
                    return Err(serde::de::Error::custom("empty batch"));
                }
                let items = raw
                    .into_iter()
                    .map(|value| {
                        let id = value
                            .get("id")
                            .and_then(|v| serde_json::from_value::<RequestId>(v.clone()).ok())
                            .unwrap_or(RequestId::Null);
                        match serde_json::from_value::<Envelope>(value) {
                            Ok(envelope) => envelope.into(),
                            Err(_) => MessageEnvelope::Response(crate::types::Response::error(
                                id,
                                Error::new(ErrorCode::InvalidRequest, "Invalid Request"),
                            )),
                        }
                    })
                    .collect();
                Ok(Batch(items))
            }
        }

        impl From<Response> for crate::types::Response {
            fn from(resp: Response) -> Self {
                match resp {
                    Response::Ok(ok) => Self::Ok(ok),
                    Response::Err(err) => Self::Err(err),
                }
            }
        }

        impl From<Envelope> for MessageEnvelope {
            fn from(envelope: Envelope) -> Self {
                match envelope {
                    Envelope::Request(r) => Self::Request(r),
                    Envelope::Response(r) => Self::Response(r.into()),
                    Envelope::Notification(n) => Self::Notification(n),
                }
            }
        }
    }

    /// What a decode came to, in terms both decoders can be compared in: the
    /// `Debug` of each message it produced, or the category it failed with.
    #[derive(Debug, PartialEq)]
    enum Outcome {
        One(String),
        Batch(Vec<String>),
        Failed(Category),
    }

    fn one(envelope: MessageEnvelope) -> Outcome {
        Outcome::One(format!("{envelope:?}"))
    }

    fn of_message(msg: Message) -> Outcome {
        match msg {
            Message::Request(r) => one(MessageEnvelope::Request(r)),
            Message::Response(r) => one(MessageEnvelope::Response(r)),
            Message::Notification(n) => one(MessageEnvelope::Notification(n)),
            Message::Batch(b) => Outcome::Batch(b.iter().map(|e| format!("{e:?}")).collect()),
        }
    }

    fn of_untagged(msg: untagged::Message) -> Outcome {
        match msg {
            untagged::Message::Request(r) => one(MessageEnvelope::Request(r)),
            untagged::Message::Response(r) => one(MessageEnvelope::Response(r.into())),
            untagged::Message::Notification(n) => one(MessageEnvelope::Notification(n)),
            untagged::Message::Batch(b) => {
                Outcome::Batch(b.0.iter().map(|e| format!("{e:?}")).collect())
            }
        }
    }

    fn outcome<T>(decoded: serde_json::Result<T>, of: impl FnOnce(T) -> Outcome) -> Outcome {
        decoded.map_or_else(|err| Outcome::Failed(err.classify()), of)
    }

    /// Decodes `input` with both decoders -- as a [`Message`], a
    /// [`MessageEnvelope`] and a [`Response`], from a `&str`, from bytes and
    /// from a `Value` -- and panics on the first disagreement.
    fn assert_same(input: &str) {
        let old = outcome(
            serde_json::from_str::<untagged::Message>(input),
            of_untagged,
        );
        let new = outcome(serde_json::from_str::<Message>(input), of_message);
        assert_eq!(new, old, "Message from a str: {input}");

        assert_same_bytes(input.as_bytes());

        let old = outcome(serde_json::from_str::<untagged::Envelope>(input), |e| {
            one(e.into())
        });
        let new = outcome(serde_json::from_str::<MessageEnvelope>(input), one);
        assert_eq!(new, old, "MessageEnvelope from a str: {input}");

        let old = outcome(serde_json::from_str::<untagged::Response>(input), |r| {
            one(MessageEnvelope::Response(r.into()))
        });
        let new = outcome(serde_json::from_str::<Response>(input), |r| {
            one(MessageEnvelope::Response(r))
        });
        assert_eq!(new, old, "Response from a str: {input}");

        if let Ok(value) = serde_json::from_str::<Value>(input) {
            let old = outcome(
                serde_json::from_value::<untagged::Message>(value.clone()),
                of_untagged,
            );
            let new = outcome(serde_json::from_value::<Message>(value), of_message);
            assert_eq!(new, old, "Message from a Value: {input}");
        }
    }

    fn assert_same_bytes(input: &[u8]) {
        let old = outcome(
            serde_json::from_slice::<untagged::Message>(input),
            of_untagged,
        );
        let new = outcome(serde_json::from_slice::<Message>(input), of_message);
        assert_eq!(
            new,
            old,
            "Message from bytes: {}",
            String::from_utf8_lossy(input)
        );
    }

    fn errors() -> Vec<Error> {
        vec![
            Error::new(ErrorCode::ParseError, "Parse error"),
            Error::new(ErrorCode::InvalidRequest, "Invalid Request"),
            Error::new(ErrorCode::MethodNotFound, "no such method"),
            Error::new(ErrorCode::InvalidParams, "bad params")
                .with_data(json!({ "supported": ["2026-07-28"], "requested": "1999-01-01" })),
            Error::new(ErrorCode::InternalError, "boom"),
            Error::new(ErrorCode::InsufficientScope, "insufficient scope")
                .with_data(json!({ "missingScopes": ["memory:write"] })),
            Error::new(-32000, "Server not initialized"),
        ]
    }

    /// Every shape of message neva puts on the wire, as it puts it there.
    fn sent() -> Vec<String> {
        let ids = [
            RequestId::Number(1),
            RequestId::Number(-7),
            RequestId::String("abc".into()),
            RequestId::Uuid(uuid::Uuid::from_u128(0x1234_5678)),
            RequestId::from_wire("user/7"),
            RequestId::Null,
        ];
        let methods = [
            "server/discover",
            "initialize",
            "ping",
            "tools/list",
            "tools/call",
            "resources/list",
            "resources/read",
            "resources/templates/list",
            "resources/subscribe",
            "prompts/list",
            "prompts/get",
            "completion/complete",
            "subscriptions/listen",
            "tasks/get",
            "tasks/cancel",
            "sampling/createMessage",
            "elicitation/create",
            "roots/list",
            "logging/setLevel",
        ];
        let notifications = [
            "notifications/initialized",
            "notifications/cancelled",
            "notifications/progress",
            "notifications/message",
            "notifications/stderr",
            "notifications/resources/updated",
            "notifications/resources/list_changed",
            "notifications/tools/list_changed",
            "notifications/prompts/list_changed",
            "notifications/subscriptions/acknowledged",
            "notifications/elicitation/complete",
            "notifications/tasks/status",
        ];
        let params = [
            None,
            Some(Value::Null),
            Some(json!({})),
            Some(json!({
                "name": "search",
                "arguments": { "query": "rust mcp", "limit": 10 },
                "_meta": {
                    "progressToken": 42,
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": { "elicitation": {} },
                    "io.modelcontextprotocol/clientInfo": { "name": "c", "version": "1" }
                }
            })),
            Some(json!({ "progressToken": "t", "progress": 0.5, "total": 1 })),
            Some(json!([1, "two", null])),
            Some(json!("text")),
        ];
        let results = [
            json!({}),
            json!({ "tools": [{ "name": "t", "inputSchema": { "type": "object" } }], "nextCursor": "c" }),
            json!({ "content": [{ "type": "text", "text": "hi" }], "isError": false }),
            json!({
                "resultType": "input_required",
                "inputRequests": { "a": { "method": "elicitation/create", "params": {} } },
                "requestState": "v1.0.sealed"
            }),
            json!({ "supportedVersions": ["2026-07-28"], "capabilities": {}, "ttlMs": 0 }),
            json!({ "resultType": "task", "taskId": "t1", "status": "working" }),
            Value::Null,
            json!([1, 2]),
            json!("ok"),
            json!(0),
            json!(true),
        ];

        let mut messages: Vec<Message> = Vec::new();
        for id in &ids {
            for method in methods {
                for p in &params {
                    messages.push(Request::new(Some(id.clone()), method, p.clone()).into());
                }
            }
            for result in &results {
                messages.push(Response::success(id.clone(), result.clone()).into());
            }
            for error in errors() {
                messages.push(Response::error(id.clone(), error).into());
            }
            messages.push(Response::empty(id.clone()).into());
        }
        for method in notifications {
            for p in &params {
                messages.push(Notification::new(method, p.clone()).into());
            }
        }

        let envelopes: Vec<MessageEnvelope> = messages
            .iter()
            .map(|msg| match msg.clone() {
                Message::Request(r) => MessageEnvelope::Request(r),
                Message::Response(r) => MessageEnvelope::Response(r),
                Message::Notification(n) => MessageEnvelope::Notification(n),
                Message::Batch(_) => unreachable!("no batches yet"),
            })
            .collect();
        for chunk in envelopes.chunks(7) {
            messages.push(Message::Batch(MessageBatch::new(chunk.to_vec()).unwrap()));
        }

        let mut wire: Vec<String> = messages
            .iter()
            .map(|msg| serde_json::to_string(msg).unwrap())
            .collect();
        wire.extend(
            messages
                .iter()
                .step_by(13)
                .map(|msg| serde_json::to_string_pretty(msg).unwrap()),
        );
        wire
    }

    /// What other peers send that neva does not: legacy handshakes, other
    /// SDKs' replies, members in another order, escapes.
    const RECEIVED: &[&str] = &[
        r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"c","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","id":"7","result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"s","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"Server not initialized"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"result":{},"id":1,"jsonrpc":"2.0"}"#,
        r#"{"params":{},"method":"tools/list","id":1,"jsonrpc":"2.0"}"#,
        r#"{"error":{"data":null,"message":"m","code":-32601},"id":"x","jsonrpc":"2.0"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/été","params":{"s":"😀"}}"#,
        r#"{"jsonrpc":"2.0","id":"a\"b","method":"x\\y"}"#,
        " \n\t{ \"jsonrpc\" : \"2.0\" , \"method\" : \"ping\" } \n",
    ];

    /// The lines `parse_line_tests` in the stdio transport feeds it, and the
    /// bodies the batch tests above use.
    const TRANSPORT_LINES: &[&str] = &[
        r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"Server not initialized"}}"#,
        r#"{"jsonrpc":"2.0","id":7,"error":{"code":"not a number"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":"not a number"}}"#,
        "total garbage, no id",
        r#"{"jsonrpc":"2.0","method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":42,"method":123}"#,
        r#"{"jsonrpc":"2.0","id":"abc","result":}"#,
        "not json at all",
        "{",
        r#"{"jsonrpc":"2.0","id":"abc","totally":"unknown"}"#,
        r#"{"jsonrpc":"2.0","method":123}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":123}"#,
        r#"{"jsonrpc":"2.0","totally":"unknown"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":123}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":{"nested":"object"}}"#,
        r#"{"jsonrpc":"2.0","id":"abc","method":null,"params":{}}"#,
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping","params":null},{"not":"valid json-rpc"}]"#,
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping","params":null},{"jsonrpc":"2.0","id":2,"params":"not-an-object-and-no-method"}]"#,
        r#"[{"not":"valid"},{"also":"not valid"}]"#,
        "[]",
    ];

    /// The corners the old declaration order decided, each of which has to
    /// come out the same way.
    const CORNERS: &[&str] = &[
        // `id`: null, of no id type, at the edges of the integers.
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1.0,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1e3,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":-0,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":{"a":1},"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":18446744073709551615,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":-9223372036854775808,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":184467440737095516150,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":"a/b/1","method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":"","method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":true,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":null,"result":{}}"#,
        // `method` beside `result` or `error`.
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","result":{}}"#,
        r#"{"jsonrpc":"2.0","method":"ping","result":{}}"#,
        r#"{"jsonrpc":"2.0","id":true,"method":"ping","result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":5,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","error":{"code":1,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","method":"ping","error":{"code":1,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","method":"ping","error":"not an error"}"#,
        // `result` and `error`, together and alone.
        r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m"},"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{},"error":"junk"}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":null}"#,
        r#"{"jsonrpc":"2.0","result":{}}"#,
        r#"{"jsonrpc":"2.0","error":{"code":1,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1}"#,
        // The `error` object.
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1.5,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":2147483647,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":2147483648,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":-2147483649,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":18446744073709551615,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":"1","message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":null,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":5}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","data":null}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","data":[1,{"x":2}]}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","extra":{"x":[true]}}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":null}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":"boom"}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":[1]}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":42}"#,
        // Unknown members.
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","extra":{"deep":[1,2,{"x":null}]}}"#,
        r#"{"jsonrpc":"2.0","method":"ping","x":1}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{},"x":[]}"#,
        r#"{"code":1,"message":"m"}"#,
        r#"{}"#,
        // `jsonrpc`: missing, mistyped, any string.
        r#"{"id":1,"method":"ping"}"#,
        r#"{"method":"ping"}"#,
        r#"{"id":1,"result":{}}"#,
        r#"{"id":1,"error":{"code":1,"message":"m"}}"#,
        r#"{"jsonrpc":2.0,"id":1,"method":"ping"}"#,
        r#"{"jsonrpc":null,"id":1,"method":"ping"}"#,
        r#"{"jsonrpc":{"v":"2.0"},"id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"","method":"ping"}"#,
        // `params` of every type.
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":null}"#,
        r#"{"jsonrpc":"2.0","method":"ping","params":null}"#,
        r#"{"jsonrpc":"2.0","method":"ping","params":[1,2]}"#,
        r#"{"jsonrpc":"2.0","method":"ping","params":"s"}"#,
        r#"{"jsonrpc":"2.0","method":"ping","params":0}"#,
        r#"{"jsonrpc":"2.0","method":"ping","params":false}"#,
        // A member named twice.
        r#"{"jsonrpc":"2.0","jsonrpc":"2.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"id":true,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","method":"pong"}"#,
        r#"{"jsonrpc":"2.0","method":"ping","method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{},"params":{}}"#,
        r#"{"jsonrpc":"2.0","method":"ping","params":1,"params":2,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{},"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"id":2,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","result":{},"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","method":"x","result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m"},"error":{"code":1,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"m"},"error":1}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"code":2,"message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","message":"n"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","data":1,"data":2}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","x":1,"x":2}}"#,
        r#"{"x":1,"x":2,"jsonrpc":"2.0","method":"ping"}"#,
        // Not an object.
        r#""ping""#,
        "42",
        "-1.5",
        "true",
        "null",
        "[1,2,3]",
        r#"["a"]"#,
        r#"["a","b"]"#,
        r#"["2.0",1]"#,
        "[{}]",
        "[[1,2]]",
        "[null]",
        "[[]]",
        r#"[{"jsonrpc":"2.0","method":"ping"},5,"x",{"id":9},{"id":"s","jsonrpc":1}]"#,
        // Batch items, read through a `Value`: the last of a repeat wins.
        r#"[{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}]"#,
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping","method":5}]"#,
        r#"[{"jsonrpc":"2.0","id":1,"method":5,"method":"ping"}]"#,
        r#"[{"jsonrpc":"2.0","id":1,"error":{"code":1,"code":"x","message":"m"}}]"#,
        r#"[{"jsonrpc":"2.0","id":1,"error":{"code":"x","code":1,"message":"m"}}]"#,
        r#"[{"jsonrpc":"2.0","id":1,"result":{},"result":{}}]"#,
        r#"[{"jsonrpc":"2.0","id":true,"method":"ping"}]"#,
        r#"[{"jsonrpc":"2.0","id":true}]"#,
        r#"[{"jsonrpc":"2.0","id":{"a":1}}]"#,
        r#"[{"jsonrpc":"2.0","id":"x","id":true}]"#,
        r#"[{"jsonrpc":"2.0","id":true,"id":"x"}]"#,
        r#"[{"jsonrpc":"2.0","id":null,"method":5}]"#,
        r#"[{"jsonrpc":"2.0","id":"a/b","totally":"unknown"}]"#,
        // Broken JSON: a syntax or EOF error, wherever it is.
        "",
        " ",
        "{\"jsonrpc\":",
        r#"{"jsonrpc":"2.0",}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"} trailing"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}}"#,
        r#"{"jsonrpc":5,"id":}"#,
        r#"{"jsonrpc":"2.0","id":true,"method":"ping","params":{"a":}}"#,
        r#"{"jsonrpc":"2.0","id":{"a":},"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":"x","message":}}"#,
        r#"{"x":1} garbage"#,
        r#"[{"jsonrpc":"2.0","method":"ping"},]"#,
        r#"[{"jsonrpc":"2.0","method":"ping"}"#,
        r#"[{"jsonrpc":"2.0","method":"ping"},{"bad":}]"#,
        r#"[1,2,{"x":tru}]"#,
        r#"{"jsonrpc":"2.0","method":"ping","x":1e400}"#,
        r#"{"jsonrpc":"2.0","method":"ping","x":[-1e400]}"#,
        r#"{"jsonrpc":"2.0","id":{"n":1e400},"method":"ping"}"#,
        r#"[{"jsonrpc":"2.0","method":"ping","x":1e400}]"#,
        r#"{"jsonrpc":"2.0","method":"ping","x":"\ud800"}"#,
        r#"{"jsonrpc":"2.0","method":"ping","x":"\q"}"#,
        r#"{"jsonrpc":"2.0","method":"ping","\ud800":1}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","x":"\ud800"}}"#,
        r#"{"jsonrpc":"2.0","method":"ping","x":nul}"#,
        "{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"x\":\"a\u{1}b\"}",
    ];

    /// One corner can only be written in bytes: invalid UTF-8, which the
    /// buffer caught wherever it was.
    fn invalid_utf8() -> Vec<Vec<u8>> {
        // `~` stands for a 0xFF byte.
        [
            r#"{"jsonrpc":"2.0","method":"ping","x":"~"}"#,
            r#"{"jsonrpc":"2.0","method":"ping","x":{"y":["~"]}}"#,
            r#"{"jsonrpc":"2.0","method":"ping","params":{"a":"~"}}"#,
            r#"{"jsonrpc":"2.0","method":"p~ng"}"#,
            r#"{"jsonrpc":"2.0","method":"ping","~":1}"#,
            r#"{"jsonrpc":"2.0","id":{"a":"~"},"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m","x":"~"}}"#,
            r#"[{"jsonrpc":"2.0","method":"ping","x":"~"}]"#,
            r#"[1,"~"]"#,
        ]
        .iter()
        .map(|s| {
            s.bytes()
                .map(|b| if b == b'~' { 0xFF } else { b })
                .collect()
        })
        .collect()
    }

    /// Nesting past serde_json's recursion limit, and just under it.
    fn nested() -> Vec<String> {
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        [100, 126, 127, 128, 200]
            .into_iter()
            .flat_map(|n| {
                [
                    format!(r#"{{"jsonrpc":"2.0","method":"ping","x":{}}}"#, deep(n)),
                    format!(
                        r#"{{"jsonrpc":"2.0","method":"ping","params":{}}}"#,
                        deep(n)
                    ),
                    format!(r#"{{"jsonrpc":"2.0","id":{},"method":"ping"}}"#, deep(n)),
                    format!(r#"[{{"jsonrpc":"2.0","method":"ping","x":{}}}]"#, deep(n)),
                    deep(n),
                ]
            })
            .collect()
    }

    /// #140's "done when": every message shape decodes to the same variant as
    /// it did, or fails with the same classification.
    #[test]
    fn decodes_as_the_untagged_derive_did() {
        let corpus = sent()
            .into_iter()
            .chain(RECEIVED.iter().map(|s| s.to_string()))
            .chain(TRANSPORT_LINES.iter().map(|s| s.to_string()))
            .chain(CORNERS.iter().map(|s| s.to_string()))
            .chain(nested());
        for input in corpus {
            assert_same(&input);
        }
        for input in invalid_utf8() {
            assert_same_bytes(&input);
        }
    }

    /// The one difference, on purpose: the derive read an array as a struct,
    /// member by position, wherever a struct could go. An array at the top is
    /// a batch now, and one where a message or an `error` object belongs is
    /// neither.
    #[test]
    fn an_array_is_never_read_as_a_struct() {
        for input in [
            r#"["2.0",1,"ping",null]"#,
            r#"["2.0",1,{}]"#,
            r#"["2.0","notifications/progress",null]"#,
        ] {
            let old = serde_json::from_str::<untagged::Message>(input).unwrap();
            assert!(
                !matches!(old, untagged::Message::Batch(_)),
                "the derive read it as a struct: {input}"
            );

            let Message::Batch(batch) = serde_json::from_str::<Message>(input).unwrap() else {
                panic!("an array is a batch: {input}");
            };
            assert!(
                batch.iter().all(|item| matches!(
                    item,
                    MessageEnvelope::Response(Response::Err(err))
                        if err.id == RequestId::Null && err.error.code == ErrorCode::InvalidRequest
                )),
                "no item of it is a message: {input}"
            );
        }

        let item = r#"[["2.0",1,"ping",null]]"#;
        let Message::Batch(batch) = serde_json::from_str::<Message>(item).unwrap() else {
            panic!("an array is a batch");
        };
        assert!(matches!(
            batch.iter().next(),
            Some(MessageEnvelope::Response(Response::Err(_)))
        ));

        let error = r#"{"jsonrpc":"2.0","id":1,"error":[-32600,"m",null]}"#;
        assert!(serde_json::from_str::<untagged::Response>(error).is_ok());
        let err = serde_json::from_str::<Message>(error).unwrap_err();
        assert_eq!(err.classify(), Category::Data);
    }

    /// What HTTP tells `ParseError` from `InvalidRequest` by: broken JSON is
    /// a syntax error even after a member of the wrong type, which a decoder
    /// that stopped at the first bad member would report as a data error.
    #[test]
    fn broken_json_after_a_mistyped_member_is_still_a_syntax_error() {
        let err = serde_json::from_str::<Message>(r#"{"jsonrpc":5,"id":}"#).unwrap_err();
        assert_eq!(err.classify(), Category::Syntax);

        let err = serde_json::from_str::<Message>(r#"{"jsonrpc":5,"id":1}"#).unwrap_err();
        assert_eq!(err.classify(), Category::Data);
    }

    /// A member nobody reads is still read through, so what is wrong inside
    /// it is still found.
    #[test]
    fn an_unknown_member_is_checked_not_skipped() {
        let mut bad = br#"{"jsonrpc":"2.0","method":"ping","x":"?"}"#.to_vec();
        if let Some(byte) = bad.iter_mut().find(|b| **b == b'?') {
            *byte = 0xFF;
        }
        let err = serde_json::from_slice::<Message>(&bad).unwrap_err();
        assert_eq!(err.classify(), Category::Syntax);

        let err = serde_json::from_str::<Message>(r#"{"jsonrpc":"2.0","method":"ping","x":1e400}"#)
            .unwrap_err();
        assert_eq!(err.classify(), Category::Syntax);
    }

    /// The batch keeps answering each item for itself: a malformed item gets
    /// its own `InvalidRequest`, under the id it carried when that id can be
    /// read.
    #[test]
    fn a_malformed_batch_item_is_answered_under_its_own_id() {
        let json = r#"[
            {"jsonrpc":"2.0","method":"ping"},
            {"jsonrpc":"2.0","id":"x"},
            {"jsonrpc":"2.0","id":true},
            7
        ]"#;
        let batch: MessageBatch = serde_json::from_str(json).unwrap();
        let items: Vec<_> = batch.iter().collect();
        assert!(matches!(items[0], MessageEnvelope::Notification(_)));
        for (item, id) in
            items[1..]
                .iter()
                .zip([RequestId::from("x"), RequestId::Null, RequestId::Null])
        {
            let MessageEnvelope::Response(Response::Err(err)) = item else {
                panic!("a malformed item is answered: {item:?}");
            };
            assert_eq!(err.id, id);
            assert_eq!(err.error.code, ErrorCode::InvalidRequest);
        }
    }
}
