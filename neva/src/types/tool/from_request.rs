use super::CallToolRequestParams;
use crate::types::helpers::extract::{
    Arguments, ArgumentsInRequest, ArgumentsShape, HandlerArgs, RequestArguments,
};
use crate::types::request::RequestParamsMeta;
use serde::Deserialize;

#[cfg(feature = "tasks")]
use crate::types::TaskMetadata;

impl HandlerArgs for CallToolRequestParams {
    #[inline]
    fn into_parts(mut self) -> (Arguments, Option<RequestParamsMeta>) {
        (Arguments::of(self.args, &mut self.meta), self.meta)
    }
}

/// [`CallToolRequestParams`] less `arguments`, with the same names and
/// defaults.
#[derive(Deserialize)]
pub(crate) struct CallToolHead {
    name: String,
    #[serde(rename = "arguments", default)]
    _arguments: Option<ArgumentsShape>,
    #[cfg(feature = "tasks")]
    #[serde(default)]
    task: Option<TaskMetadata>,
    #[serde(rename = "_meta", default)]
    meta: Option<RequestParamsMeta>,
}

impl ArgumentsInRequest for CallToolRequestParams {
    type Head = CallToolHead;

    #[inline]
    fn from_head(head: CallToolHead, arguments: RequestArguments) -> Self {
        let mut meta = head.meta.unwrap_or_default();
        meta.arguments = Some(arguments);

        Self {
            name: head.name,
            args: None,
            #[cfg(feature = "tasks")]
            task: head.task,
            meta: Some(meta),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ArgNames, FromHandlerArgs, Meta, ProgressToken};
    use serde_json::Value;
    use serde_json::json;
    use std::collections::HashMap;

    fn params(args: Option<HashMap<String, Value>>) -> CallToolRequestParams {
        CallToolRequestParams {
            name: "tool".into(),
            args,
            meta: None,
            #[cfg(feature = "tasks")]
            task: None,
        }
    }

    fn meta(meta: RequestParamsMeta) -> CallToolRequestParams {
        CallToolRequestParams {
            name: "tool".into(),
            args: None,
            meta: Some(meta),
            #[cfg(feature = "tasks")]
            task: None,
        }
    }

    #[test]
    fn it_extracts_a_single_arg() {
        let params = params(Some(HashMap::from([("arg0".into(), json!({ "test": 1 }))])));

        let arg: (Value,) = FromHandlerArgs::from_args(params, &ArgNames::default()).unwrap();

        assert_eq!(arg.0, json!({ "test": 1 }));
    }

    #[test]
    fn it_extracts_args_by_declared_name() {
        let params = params(Some(HashMap::from([
            ("age".into(), json!(30)),
            ("name".into(), json!("John")),
        ])));

        let (name, age): (String, i32) =
            FromHandlerArgs::from_args(params, &ArgNames::new(["name", "age"])).unwrap();

        assert_eq!(name, "John");
        assert_eq!(age, 30);
    }

    #[test]
    fn it_extracts_same_typed_args_without_swapping_them() {
        // The regression this whole path exists for: two arguments of the same
        // type are told apart by name, never by their order in the map.
        let params = params(Some(HashMap::from([
            ("last".into(), json!("Doe")),
            ("first".into(), json!("John")),
        ])));

        let (first, last): (String, String) =
            FromHandlerArgs::from_args(params, &ArgNames::new(["first", "last"])).unwrap();

        assert_eq!(first, "John");
        assert_eq!(last, "Doe");
    }

    #[test]
    fn it_extracts_positional_args_when_no_names_declared() {
        let params = params(Some(HashMap::from([
            ("arg1".into(), json!("John")),
            ("arg0".into(), json!(30)),
        ])));

        let (age, name): (i32, String) =
            FromHandlerArgs::from_args(params, &ArgNames::default()).unwrap();

        assert_eq!(age, 30);
        assert_eq!(name, "John");
    }

    #[test]
    fn it_resolves_an_absent_optional_arg_to_none() {
        let params = params(Some(HashMap::from([("name".into(), json!("John"))])));

        let (name, age): (String, Option<i32>) =
            FromHandlerArgs::from_args(params, &ArgNames::new(["name", "age"])).unwrap();

        assert_eq!(name, "John");
        assert_eq!(age, None);
    }

    #[test]
    fn it_reports_a_missing_arg_by_name() {
        let params = params(Some(HashMap::from([("name".into(), json!("John"))])));

        let err = <(String, i32)>::from_args(params, &ArgNames::new(["name", "age"])).unwrap_err();

        assert_eq!(err.code, crate::error::ErrorCode::InvalidParams);
        assert!(
            err.to_string().contains("missing required argument `age`"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn it_reports_a_missing_required_arg_that_would_accept_null() {
        // `serde_json::Value` deserializes from `null` quite happily, so
        // optionality cannot be inferred from a synthetic null failing: the
        // argument is required and its absence has to be reported as such.
        let params = params(Some(HashMap::new()));

        let err = <(Value,)>::from_args(params, &ArgNames::new(["payload"])).unwrap_err();

        assert_eq!(err.code, crate::error::ErrorCode::InvalidParams);
        assert!(
            err.to_string()
                .contains("missing required argument `payload`"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn it_reads_an_explicit_null_for_a_null_accepting_required_arg() {
        // Sent explicitly, `null` is a value the argument accepts -- only its
        // *absence* is the error.
        let params = params(Some(HashMap::from([("payload".into(), Value::Null)])));

        let (payload,): (Value,) =
            FromHandlerArgs::from_args(params, &ArgNames::new(["payload"])).unwrap();

        assert_eq!(payload, Value::Null);
    }

    #[test]
    fn it_reports_a_mistyped_arg_by_name() {
        let params = params(Some(HashMap::from([("age".into(), json!("thirty"))])));

        let err = <(i32,)>::from_args(params, &ArgNames::new(["age"])).unwrap_err();

        assert_eq!(err.code, crate::error::ErrorCode::InvalidParams);
        assert!(
            err.to_string().contains("invalid value for argument `age`"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn it_extracts_no_args() {
        let extracted: () = FromHandlerArgs::from_args(params(None), &ArgNames::default()).unwrap();

        assert_eq!(extracted, ());
    }

    #[test]
    fn it_extracts_meta() {
        let params = meta(RequestParamsMeta::default());

        let arg: (Meta<RequestParamsMeta>,) =
            FromHandlerArgs::from_args(params, &ArgNames::default()).unwrap();

        assert_eq!(arg.0.progress_token, None);
    }

    #[test]
    fn it_extracts_progress_token() {
        let params = meta(RequestParamsMeta {
            progress_token: Some(ProgressToken::Number(5)),
            ..Default::default()
        });

        let arg: (Meta<ProgressToken>,) =
            FromHandlerArgs::from_args(params, &ArgNames::default()).unwrap();

        assert_eq!(arg.0.0, ProgressToken::Number(5));
    }

    #[test]
    fn it_does_not_let_a_meta_arg_consume_an_argument_slot() {
        // `Meta<_>` comes from `_meta`, so the `String` after it still reads
        // the *first* declared argument name.
        let mut params = params(Some(HashMap::from([("name".into(), json!("John"))])));
        params.meta = Some(RequestParamsMeta {
            progress_token: Some(ProgressToken::Number(5)),
            ..Default::default()
        });

        let (token, name): (Meta<ProgressToken>, String) =
            FromHandlerArgs::from_args(params, &ArgNames::new(["name"])).unwrap();

        assert_eq!(token.0, ProgressToken::Number(5));
        assert_eq!(name, "John");
    }

    /// A `tools/call` request's params as a handler is handed them.
    fn handed(params: Value) -> crate::app::handler::HandlerParams {
        let runtime = crate::App::new().build_runtime(crate::transport::TransportProtoSender::None);
        #[cfg(not(feature = "http-server"))]
        let context = runtime.context(None);
        #[cfg(feature = "http-server")]
        let context = runtime.context(None, Default::default(), None);
        let req = crate::types::Request::new(
            Some(crate::types::RequestId::Number(1)),
            "tools/call",
            Some(params),
        );
        crate::app::handler::HandlerParams::Request(context, std::sync::Arc::new(req))
    }

    /// The params read both ways: arguments left in the request, as the
    /// default handler reads them, and copied in, as any other handler does.
    fn both(params: Value) -> [Result<CallToolRequestParams, crate::error::Error>; 2] {
        use crate::app::handler::FromHandlerParams;
        use crate::types::helpers::extract::InPlace;

        let handed = handed(params);
        [
            InPlace::<CallToolRequestParams>::from_params(&handed).map(|InPlace(params)| params),
            CallToolRequestParams::from_params(&handed),
        ]
    }

    /// The tool gets the same arguments, the same name, task and `_meta`,
    /// whichever way its params were read.
    #[test]
    fn arguments_left_in_the_request_read_as_copied_ones() {
        for params in [
            json!({ "name": "t", "arguments": { "a": 1, "b": { "c": [1, "x"] } } }),
            json!({ "name": "t", "arguments": { "a": "only" } }),
            json!({ "name": "t", "arguments": {} }),
            json!({ "name": "t", "arguments": null }),
            json!({ "name": "t" }),
            json!({ "name": "t", "arguments": { "a": 1 }, "_meta": { "progressToken": 3 } }),
            json!({ "name": "t", "arguments": { "a": 1 }, "task": { "ttl": 60 } }),
        ] {
            let [left, copied] = both(params.clone()).map(|read| read.expect("well-formed"));
            assert_eq!(left.name, copied.name, "{params}");
            #[cfg(feature = "tasks")]
            assert_eq!(
                left.task.as_ref().map(|task| task.ttl),
                copied.task.as_ref().map(|task| task.ttl),
                "{params}"
            );

            assert_eq!(
                left.meta
                    .as_ref()
                    .and_then(|meta| meta.progress_token.clone()),
                copied
                    .meta
                    .as_ref()
                    .and_then(|meta| meta.progress_token.clone()),
                "{params}"
            );

            let names = ArgNames::new(["a", "b", "missing"]);
            let read =
                |params| <(Option<Value>, Option<Value>, Option<Value>)>::from_args(params, &names);
            assert_eq!(
                read(left).expect("read in place"),
                read(copied).expect("read from the copy"),
                "{params}"
            );
        }
    }

    /// What is refused is refused with the same error.
    #[test]
    fn malformed_params_fail_as_copied_ones() {
        for params in [
            json!({ "name": "t", "arguments": "not a map" }),
            json!({ "name": "t", "arguments": [1, 2] }),
            json!({ "name": "t", "arguments": 7 }),
            json!({ "arguments": { "a": 1 } }),
            json!({ "name": 42 }),
            json!([42]),
            json!(["t", { "a": 1, "b": 2 }]),
            json!("a string"),
        ] {
            let [left, copied] =
                both(params.clone()).map(|read| read.expect_err("malformed").to_string());
            assert_eq!(left, copied, "{params}");
        }
    }

    /// Params with arguments of their own -- a call made in-process -- are
    /// read from those, not from a request.
    #[test]
    fn the_params_own_arguments_win() {
        let [left, _] = both(json!({ "name": "t", "arguments": { "a": "request" } }));
        let mut params = left.expect("well-formed");
        assert!(matches!(
            params.clone().into_parts().0,
            crate::types::helpers::extract::Arguments::InPlace(_)
        ));

        params.args = Some(HashMap::from([("a".into(), json!("own"))]));
        let (a,): (String,) = FromHandlerArgs::from_args(params, &ArgNames::new(["a"])).unwrap();
        assert_eq!(a, "own");
    }
}
