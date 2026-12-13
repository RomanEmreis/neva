//! MCP middleware wrappers

use crate::{
    App,
    middleware::{
        MwContext, Next,
        make_fn::{make_mw, make_on, make_on_command},
    },
    types::{Message, Response},
};
use std::future::Future;

impl App {
    /// Registers a middleware that every message the server receives runs through.
    ///
    /// Middlewares run in the order they are registered, the first one outermost. A
    /// middleware that returns without calling `next` answers the request itself; [`Next`]
    /// says what reaches the caller.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("request {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_mw(middleware));
        self
    }

    /// Registers a middleware that only the notifications the server receives run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_notification(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("notification");
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_notification<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options
            .add_middleware(make_on(middleware, |msg| msg.is_notification()));
        self
    }

    /// Registers a middleware that only the requests the server receives run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_request(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("request {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_request<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options
            .add_middleware(make_on(middleware, |msg| msg.is_request()));
        self
    }

    /// Registers a middleware that only the responses the server receives run through: the
    /// client's answers to requests the server sent.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_response(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("response {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_response<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options
            .add_middleware(make_on(middleware, |msg| msg.is_response()));
        self
    }

    /// Registers a middleware that only `tools/call` requests run through, whichever tool they
    /// call.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_tools(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("tool call {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_tools<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on_command(
            middleware,
            crate::types::tool::commands::CALL,
        ));
        self
    }

    /// Registers a middleware that only `prompts/get` requests run through, whichever prompt
    /// they get.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_prompts(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("prompt {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_prompts<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on_command(
            middleware,
            crate::types::prompt::commands::GET,
        ));
        self
    }

    /// Registers a middleware that only `resources/read` requests run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_resources(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("read {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_resources<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on_command(
            middleware,
            crate::types::resource::commands::READ,
        ));
        self
    }

    /// Registers a middleware that only `resources/list` requests run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_list_resources(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("list resources {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_list_resources<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on_command(
            middleware,
            crate::types::resource::commands::LIST,
        ));
        self
    }

    /// Registers a middleware that only `resources/templates/list` requests run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_list_resource_templates(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("list templates {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_list_resource_templates<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on_command(
            middleware,
            crate::types::resource::commands::TEMPLATES_LIST,
        ));
        self
    }

    /// Registers a middleware that only `tools/list` requests run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_list_tools(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("list tools {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_list_tools<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on_command(
            middleware,
            crate::types::tool::commands::LIST,
        ));
        self
    }

    /// Registers a middleware that only `prompts/list` requests run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_list_prompts(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("list prompts {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_list_prompts<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on_command(
            middleware,
            crate::types::prompt::commands::LIST,
        ));
        self
    }

    /// Registers a middleware that only `initialize` requests run through.
    ///
    /// Only a legacy-protocol client sends `initialize`: an MCP 2026-07-28 client opens with
    /// `server/discover`, which [`wrap_command`](Self::wrap_command) can wrap.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let app = App::new().wrap_init(|ctx: MwContext, next: Next| async move {
    ///     eprintln!("initialize {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_init<F, R>(mut self, middleware: F) -> Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options
            .add_middleware(make_on_command(middleware, crate::commands::INIT));
        self
    }

    /// Registers a middleware that only requests for the JSON-RPC method `name` run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let mut app = App::new();
    /// app.wrap_command("server/discover", |ctx: MwContext, next: Next| async move {
    ///     eprintln!("discover {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_command<F, R>(&mut self, name: &'static str, middleware: F) -> &mut Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options
            .add_middleware(make_on_command(middleware, name));
        self
    }

    /// Registers a middleware that only `tools/call` requests for the tool `name` run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let mut app = App::new();
    /// app.wrap_tool("delete_file", |ctx: MwContext, next: Next| async move {
    ///     eprintln!("delete_file called: {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_tool<F, R>(&mut self, name: &'static str, middleware: F) -> &mut Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on(middleware, move |msg| {
            if let Message::Request(req) = msg {
                req.method == crate::types::tool::commands::CALL
                    && req
                        .params
                        .as_ref()
                        .is_some_and(|p| p.get("name").is_some_and(|n| n == name))
            } else {
                false
            }
        }));
        self
    }

    /// Registers a middleware that only `prompts/get` requests for the prompt `name` run through.
    ///
    /// # Example
    /// ```no_run
    /// use neva::prelude::*;
    ///
    /// let mut app = App::new();
    /// app.wrap_prompt("analyze", |ctx: MwContext, next: Next| async move {
    ///     eprintln!("analyze rendered: {:?}", ctx.id());
    ///     next(ctx).await
    /// });
    /// ```
    pub fn wrap_prompt<F, R>(&mut self, name: &'static str, middleware: F) -> &mut Self
    where
        F: Fn(MwContext, Next) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = Response> + Send + 'static,
    {
        self.options.add_middleware(make_on(middleware, move |msg| {
            if let Message::Request(req) = msg {
                req.method == crate::types::prompt::commands::GET
                    && req
                        .params
                        .as_ref()
                        .is_some_and(|p| p.get("name").is_some_and(|n| n == name))
            } else {
                false
            }
        }));
        self
    }
}
