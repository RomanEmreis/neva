//! Generic identity data structure for requests.

use crate::shared::{ArcSlice, ArcStr, MemChr};
use crate::types::ProgressToken;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    convert::Infallible,
    fmt::{self, Display, Formatter},
    str::FromStr,
};

const SEPARATOR: u8 = b'/';

/// A unique identifier for a request
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum RequestId {
    /// A numeric identifier
    Number(i64),

    /// A UUID identifier
    Uuid(uuid::Uuid),

    /// A string identifier
    String(ArcStr),

    /// A slash-separated path of identifiers
    Slice(ArcSlice<RequestId>),

    /// A null identifier.
    ///
    /// Used in error responses when the id cannot be extracted from a
    /// malformed request (JSON-RPC 2.0 section 5.1 requires `"id": null` in that
    /// case). Serializes as JSON `null`.
    Null,
}

impl Clone for RequestId {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            RequestId::Number(num) => RequestId::Number(*num),
            RequestId::Uuid(uuid) => RequestId::Uuid(*uuid),
            RequestId::String(str) => RequestId::String(str.clone()),
            RequestId::Slice(slice) => RequestId::Slice(slice.clone()),
            RequestId::Null => RequestId::Null,
        }
    }
}

impl Default for RequestId {
    /// `"(no id)"`, the id of a message that carries none: one string shared
    /// by every such message rather than one allocated for each.
    #[inline]
    fn default() -> RequestId {
        static NO_ID: std::sync::LazyLock<ArcStr> =
            std::sync::LazyLock::new(|| ArcStr::from("(no id)"));
        Self::String(NO_ID.clone())
    }
}

impl Display for RequestId {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            RequestId::Number(num) => write!(f, "{num}"),
            RequestId::Uuid(uuid) => write!(f, "{uuid}"),
            RequestId::String(str) => write!(f, "{str}"),
            RequestId::Slice(slice) => write!(f, "{slice}"),
            RequestId::Null => write!(f, "null"),
        }
    }
}

impl From<i64> for RequestId {
    #[inline]
    fn from(num: i64) -> Self {
        RequestId::Number(num)
    }
}

impl From<String> for RequestId {
    #[inline]
    fn from(str: String) -> Self {
        RequestId::String(ArcStr::from(str))
    }
}

impl From<&str> for RequestId {
    #[inline]
    fn from(str: &str) -> Self {
        RequestId::String(ArcStr::from(str))
    }
}

impl From<uuid::Uuid> for RequestId {
    #[inline]
    fn from(uuid: uuid::Uuid) -> Self {
        RequestId::Uuid(uuid)
    }
}

impl FromStr for RequestId {
    type Err = Infallible;

    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(RequestId::from_segment(s))
    }
}

impl From<&RequestId> for ProgressToken {
    #[inline]
    fn from(id: &RequestId) -> ProgressToken {
        match id {
            RequestId::Number(num) => ProgressToken::Number(*num),
            RequestId::Uuid(uuid) => ProgressToken::Uuid(*uuid),
            RequestId::String(str) => ProgressToken::String(str.clone()),
            // Null ids only appear in error responses; they are never used
            // as progress tokens in practice.
            RequestId::Null => ProgressToken::String("null".into()),
            RequestId::Slice(slice) => ProgressToken::Slice(
                slice
                    .iter()
                    .map(Into::into)
                    .collect::<Vec<ProgressToken>>()
                    .into(),
            ),
        }
    }
}

impl Serialize for RequestId {
    #[inline]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            RequestId::Number(n) => serializer.serialize_i64(*n),
            RequestId::Uuid(u) => u.serialize(serializer),
            RequestId::String(s) => s.serialize(serializer),
            RequestId::Slice(p) => p.serialize(serializer),
            RequestId::Null => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for RequestId {
    #[inline]
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RequestIdVisitor)
    }
}

struct RequestIdVisitor;

impl serde::de::Visitor<'_> for RequestIdVisitor {
    type Value = RequestId;

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("null, a number, UUID, string, or slash-separated path")
    }

    #[inline]
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(RequestId::Null)
    }

    #[inline]
    fn visit_i32<E>(self, value: i32) -> Result<Self::Value, E> {
        Ok(RequestId::Number(value as i64))
    }

    #[inline]
    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(RequestId::Number(value))
    }

    #[inline]
    fn visit_u32<E>(self, value: u32) -> Result<Self::Value, E> {
        Ok(RequestId::Number(value as i64))
    }

    #[inline]
    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(RequestId::Number(value as i64))
    }

    #[inline]
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(RequestId::from_wire(v))
    }
}

impl RequestId {
    /// The id a JSON string names on the wire: a UUID, a slash-separated path
    /// of ids, or the string itself.
    ///
    /// What [`RequestId`]'s `Deserialize` makes of a string, and what the
    /// one-pass [`Message`](crate::types::Message) decoder makes of an `id`
    /// member, so that the two cannot drift apart.
    pub(crate) fn from_wire(v: &str) -> Self {
        if let Ok(uuid) = uuid::Uuid::parse_str(v) {
            RequestId::Uuid(uuid)
        } else if MemChr::contains(v, SEPARATOR) {
            let parsed = MemChr::split(v, SEPARATOR)
                .map(RequestId::from_segment)
                .collect::<Vec<_>>();
            RequestId::Slice(ArcSlice::from(parsed))
        } else {
            RequestId::String(ArcStr::from(v))
        }
    }

    /// One segment of a slash-separated id: a UUID, an integer, or a string.
    fn from_segment(s: &str) -> Self {
        if let Ok(uuid) = uuid::Uuid::parse_str(s) {
            RequestId::Uuid(uuid)
        } else if let Ok(n) = s.parse::<i64>() {
            RequestId::Number(n)
        } else {
            RequestId::from(s)
        }
    }

    /// Consumes the current [`RequestId`], concatenates it with another one
    /// and returns a new [`RequestId::Slice`]
    pub fn concat(self, request_id: RequestId) -> RequestId {
        let slice = [self, request_id];
        Self::Slice(slice.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_converts_numeric_request_id_to_progress_token() {
        let id = RequestId::Number(1);
        let token = ProgressToken::from(&id);
        assert_eq!(token, ProgressToken::Number(1));
    }

    #[test]
    fn it_converts_string_request_id_to_progress_token() {
        let id = RequestId::String("abc".into());
        let token = ProgressToken::from(&id);
        assert_eq!(token, ProgressToken::String("abc".into()));
    }

    #[test]
    fn it_converts_uuid_request_id_to_progress_token() {
        let uuid = uuid::Uuid::new_v4();
        let id = RequestId::Uuid(uuid);
        let token = ProgressToken::from(&id);
        assert_eq!(token, ProgressToken::Uuid(uuid));
    }

    #[test]
    fn it_converts_slice_request_id_to_progress_token() {
        let id = RequestId::Slice([RequestId::String("user".into()), RequestId::Number(1)].into());
        let token = ProgressToken::from(&id);

        assert_eq!(
            token,
            ProgressToken::Slice(
                [
                    ProgressToken::String("user".into()),
                    ProgressToken::Number(1)
                ]
                .into()
            )
        );
    }

    /// Every message without an id shares one `"(no id)"`.
    #[test]
    fn the_default_id_is_shared() {
        let (RequestId::String(a), RequestId::String(b)) =
            (RequestId::default(), RequestId::default())
        else {
            panic!("the default id is a string");
        };
        assert_eq!(&*a, "(no id)");
        assert!(std::ptr::eq(a.as_ptr(), b.as_ptr()));
    }

    #[test]
    fn it_concatenates_request_ids() {
        let id_1 = RequestId::String("id".into());
        let id_2 = RequestId::Number(1);

        let concatenated = id_1.concat(id_2);

        assert_eq!(concatenated.to_string(), "id/1");
    }

    #[test]
    fn it_serializes_and_deserializes_slice_through_str_request_id() {
        let expected_id =
            RequestId::Slice([RequestId::String("user".into()), RequestId::Number(1)].into());

        let json = serde_json::to_string(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_str(&json).unwrap();

        assert_eq!(expected_id, new_id);
    }

    #[test]
    fn it_serializes_and_deserializes_slice_through_value_request_id() {
        let expected_id =
            RequestId::Slice([RequestId::String("user".into()), RequestId::Number(1)].into());

        let json = serde_json::to_value(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_value(json).unwrap();

        assert_eq!(expected_id, new_id);
    }

    #[test]
    fn it_serializes_and_deserializes_numeric_through_str_request_id() {
        let expected_id = RequestId::Number(10);

        let json = serde_json::to_string(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_str(&json).unwrap();

        assert_eq!(expected_id, new_id);
    }

    #[test]
    fn it_serializes_and_deserializes_numeric_through_value_request_id() {
        let expected_id = RequestId::Number(10);

        let json = serde_json::to_value(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_value(json).unwrap();

        assert_eq!(expected_id, new_id);
    }

    #[test]
    fn it_serializes_and_deserializes_string_through_str_request_id() {
        let expected_id = RequestId::String("user".into());

        let json = serde_json::to_string(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_str(&json).unwrap();

        assert_eq!(expected_id, new_id);
    }

    #[test]
    fn it_serializes_and_deserializes_string_through_value_request_id() {
        let expected_id = RequestId::String("user".into());

        let json = serde_json::to_value(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_value(json).unwrap();

        assert_eq!(expected_id, new_id);
    }

    #[test]
    fn it_serializes_and_deserializes_uuid_through_str_request_id() {
        let expected_id = RequestId::Uuid(uuid::Uuid::new_v4());

        let json = serde_json::to_string(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_str(&json).unwrap();

        assert_eq!(expected_id, new_id);
    }

    #[test]
    fn it_serializes_and_deserializes_uuid_through_value_request_id() {
        let expected_id = RequestId::Uuid(uuid::Uuid::new_v4());

        let json = serde_json::to_value(&expected_id).unwrap();
        let new_id: RequestId = serde_json::from_value(json).unwrap();

        assert_eq!(expected_id, new_id);
    }
}
