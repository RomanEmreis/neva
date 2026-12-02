use super::GetPromptRequestParams;
use crate::types::helpers::extract::{
    Arguments, ArgumentsInRequest, ArgumentsShape, HandlerArgs, RequestArguments,
};
use crate::types::request::RequestParamsMeta;
use serde::Deserialize;

impl HandlerArgs for GetPromptRequestParams {
    #[inline]
    fn into_parts(mut self) -> (Arguments, Option<RequestParamsMeta>) {
        (Arguments::of(self.args, &mut self.meta), self.meta)
    }
}

/// [`GetPromptRequestParams`] less `arguments`, with the same names.
#[derive(Deserialize)]
pub(crate) struct GetPromptHead {
    name: String,
    #[serde(rename = "arguments", default)]
    _arguments: Option<ArgumentsShape>,
    #[serde(rename = "_meta", default)]
    meta: Option<RequestParamsMeta>,
}

impl ArgumentsInRequest for GetPromptRequestParams {
    type Head = GetPromptHead;

    #[inline]
    fn from_head(head: GetPromptHead, arguments: RequestArguments) -> Self {
        let mut meta = head.meta.unwrap_or_default();
        meta.arguments = Some(arguments);

        Self {
            name: head.name,
            args: None,
            meta: Some(meta),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ArgNames, FromHandlerArgs};
    use serde_json::Value;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn it_publishes_an_optional_arg_as_not_required() {
        use crate::types::prompt::Prompt;

        let prompt = Prompt::new(
            "analyze",
            |topic: String, tone: Option<String>| async move {
                (format!("{topic}/{tone:?}"), crate::types::Role::User)
            },
        );
        let args = prompt.args.as_ref().unwrap();

        assert_eq!(args.len(), 2);
        assert_eq!(args[0].required, Some(true));
        assert_eq!(args[1].required, Some(false));
    }

    #[test]
    fn it_resolves_an_absent_optional_arg_to_none() {
        let params = GetPromptRequestParams {
            name: "analyze".into(),
            args: Some(HashMap::from([("topic".into(), json!("rust"))])),
            meta: None,
        };

        let (topic, tone): (String, Option<String>) =
            FromHandlerArgs::from_args(params, &ArgNames::new(["topic", "tone"])).unwrap();

        assert_eq!(topic, "rust");
        assert_eq!(tone, None);
    }

    #[test]
    fn it_extracts_args_by_declared_name() {
        let params = GetPromptRequestParams {
            name: "prompt".into(),
            args: Some(HashMap::from([
                ("tone".into(), json!("formal")),
                ("topic".into(), json!("rust")),
            ])),
            meta: None,
        };

        let (topic, tone): (String, String) =
            FromHandlerArgs::from_args(params, &ArgNames::new(["topic", "tone"])).unwrap();

        assert_eq!(topic, "rust");
        assert_eq!(tone, "formal");
    }

    /// The params read both ways: arguments left in the request, as the
    /// default `prompts/get` handler reads them, and copied in.
    fn both(params: Value) -> [Result<GetPromptRequestParams, crate::error::Error>; 2] {
        use crate::app::handler::{FromHandlerParams, HandlerParams};
        use crate::types::helpers::extract::InPlace;

        let runtime = crate::App::new().build_runtime(crate::transport::TransportProtoSender::None);
        #[cfg(not(feature = "http-server"))]
        let context = runtime.context(None);
        #[cfg(feature = "http-server")]
        let context = runtime.context(None, Default::default(), None);
        let req = crate::types::Request::new(
            Some(crate::types::RequestId::Number(1)),
            "prompts/get",
            Some(params),
        );
        let handed = HandlerParams::Request(context, std::sync::Arc::new(req));
        [
            InPlace::<GetPromptRequestParams>::from_params(&handed).map(|InPlace(params)| params),
            GetPromptRequestParams::from_params(&handed),
        ]
    }

    #[test]
    fn arguments_left_in_the_request_read_as_copied_ones() {
        for params in [
            json!({ "name": "p", "arguments": { "topic": "rust", "depth": 2 } }),
            json!({ "name": "p", "arguments": null }),
            json!({ "name": "p" }),
        ] {
            let [left, copied] = both(params.clone()).map(|read| read.expect("well-formed"));
            assert_eq!(left.name, copied.name, "{params}");

            let names = ArgNames::new(["topic", "depth"]);
            let read = |params| <(Option<String>, Option<u8>)>::from_args(params, &names);
            assert_eq!(
                read(left).expect("read in place"),
                read(copied).expect("read from the copy"),
                "{params}"
            );
        }

        for params in [
            json!({ "name": "p", "arguments": "not a map" }),
            json!({ "arguments": {} }),
            json!(["p"]),
        ] {
            let [left, copied] =
                both(params.clone()).map(|read| read.expect_err("malformed").to_string());
            assert_eq!(left, copied, "{params}");
        }
    }
}
