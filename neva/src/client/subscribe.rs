//! Handlers for the notifications a server sends a [`Client`].

use super::Client;
use crate::types::notification::Notification;
use std::future::Future;

impl Client {
    /// Registers `handler` for `notifications/resources/updated`, which the server sends when a
    /// resource the client subscribed to changes.
    ///
    /// Call it after [`connect`](Client::connect), which learns the server's capabilities.
    /// Under MCP 2026-07-28 the notification arrives on a stream opened with
    /// `Client::listen`; the legacy protocol sends it on the connection itself.
    ///
    /// # Panics
    /// if the server did not declare `resources.subscribe`, or the client is not connected.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{Client, error::Error};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> Result<(), Error> {
    /// let mut client = Client::new()
    ///     .with_options(|opt| opt.with_default_http());
    /// client.connect().await?;
    ///
    /// client.on_resource_changed(|notification| async move {
    ///     println!("{notification:?}");
    /// });
    /// # client.disconnect().await
    /// # }
    /// ```
    pub fn on_resource_changed<F, R>(&mut self, handler: F)
    where
        F: Fn(Notification) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = ()> + Send,
    {
        assert!(
            self.is_resource_subscription_supported(),
            "Server does not support resource subscriptions"
        );

        self.subscribe(crate::types::resource::commands::UPDATED, handler);
    }

    /// Registers `handler` for `notifications/resources/list_changed`, which the server sends
    /// when its list of resources changes.
    ///
    /// Call it after [`connect`](Client::connect), which learns the server's capabilities.
    /// Under MCP 2026-07-28 the notification arrives on a stream opened with
    /// `Client::listen`; the legacy protocol sends it on the connection itself.
    ///
    /// # Panics
    /// if the server did not declare `resources.listChanged`, or the client is not connected.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{Client, error::Error};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> Result<(), Error> {
    /// let mut client = Client::new()
    ///     .with_options(|opt| opt.with_default_http());
    /// client.connect().await?;
    ///
    /// client.on_resources_changed(|notification| async move {
    ///     println!("{notification:?}");
    /// });
    /// # client.disconnect().await
    /// # }
    /// ```
    pub fn on_resources_changed<F, R>(&mut self, handler: F)
    where
        F: Fn(Notification) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = ()> + Send,
    {
        assert!(
            self.is_resource_list_changed_supported(),
            "Server does not support resource list changed events"
        );

        self.subscribe(crate::types::resource::commands::LIST_CHANGED, handler);
    }

    /// Registers `handler` for `notifications/tools/list_changed`, which the server sends when
    /// its list of tools changes.
    ///
    /// Call it after [`connect`](Client::connect), which learns the server's capabilities.
    /// Under MCP 2026-07-28 the notification arrives on a stream opened with
    /// `Client::listen`; the legacy protocol sends it on the connection itself.
    ///
    /// # Panics
    /// if the server did not declare `tools.listChanged`, or the client is not connected.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{Client, error::Error};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> Result<(), Error> {
    /// let mut client = Client::new()
    ///     .with_options(|opt| opt.with_default_http());
    /// client.connect().await?;
    ///
    /// client.on_tools_changed(|notification| async move {
    ///     println!("{notification:?}");
    /// });
    /// # client.disconnect().await
    /// # }
    /// ```
    pub fn on_tools_changed<F, R>(&mut self, handler: F)
    where
        F: Fn(Notification) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = ()> + Send,
    {
        assert!(
            self.is_tools_list_changed_supported(),
            "Server does not support tools list changed events"
        );

        self.subscribe(crate::types::tool::commands::LIST_CHANGED, handler);
    }

    /// Registers `handler` for `notifications/prompts/list_changed`, which the server sends
    /// when its list of prompts changes.
    ///
    /// Call it after [`connect`](Client::connect), which learns the server's capabilities.
    /// Under MCP 2026-07-28 the notification arrives on a stream opened with
    /// `Client::listen`; the legacy protocol sends it on the connection itself.
    ///
    /// # Panics
    /// if the server did not declare `prompts.listChanged`, or the client is not connected.
    ///
    /// # Example
    /// ```no_run
    /// use neva::{Client, error::Error};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> Result<(), Error> {
    /// let mut client = Client::new()
    ///     .with_options(|opt| opt.with_default_http());
    /// client.connect().await?;
    ///
    /// client.on_prompts_changed(|notification| async move {
    ///     println!("{notification:?}");
    /// });
    /// # client.disconnect().await
    /// # }
    /// ```
    pub fn on_prompts_changed<F, R>(&mut self, handler: F)
    where
        F: Fn(Notification) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = ()> + Send,
    {
        assert!(
            self.is_prompts_list_changed_supported(),
            "Server does not support prompts list changed events"
        );

        self.subscribe(crate::types::prompt::commands::LIST_CHANGED, handler);
    }

    /// Registers `handler` for `notifications/elicitation/complete`, which the server sends when
    /// a URL elicitation is completed.
    ///
    /// # Panics
    /// if the client did not declare the elicitation capability.
    #[cfg(feature = "legacy-spec")]
    pub fn on_elicitation_completed<F, R>(&mut self, handler: F)
    where
        F: Fn(Notification) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = ()> + Send,
    {
        assert!(
            self.is_elicitation_supported(),
            "Client does not support elicitation. You may configure it with `Client::with_options(|opt| opt.with_elicitation())` method."
        );

        self.subscribe(crate::types::elicitation::commands::COMPLETE, handler);
    }

    /// Registers `handler` for the notification the server sends when a task changes.
    ///
    /// # Panics
    /// if the client did not declare the tasks capability, or the server did not.
    #[cfg(feature = "tasks")]
    pub fn on_task_status<F, R>(&mut self, handler: F)
    where
        F: Fn(Notification) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = ()> + Send,
    {
        self.ensure_tasks_supported();

        self.subscribe(crate::types::task::commands::STATUS, handler);
    }
}

impl Client {
    /// Registers `handler` for the notification method `event`, replacing a handler registered
    /// for it earlier.
    ///
    /// Handlers run on a task of their own, one notification at a time and in
    /// the order the notifications arrived, so a handler sees a call's progress
    /// in order. The answers to calls do not wait for them: a call can return
    /// before the handler has run for a notification that arrived ahead of its
    /// answer.
    ///
    /// Unlike the `on_*` helpers it checks no capability, and it may be called before
    /// [`connect`](Client::connect).
    ///
    /// With the `tracing` feature, `connect` writes `notifications/message`,
    /// `notifications/stderr` and `notifications/progress` to `tracing`, each
    /// unless a handler was registered for it first.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let mut client = Client::new();
    ///
    /// client.subscribe("notifications/message", |notification| async move {
    ///     println!("{notification:?}");
    /// });
    /// ```
    pub fn subscribe<E, F, R>(&mut self, event: E, handler: F)
    where
        E: Into<String>,
        F: Fn(Notification) -> R + Clone + Send + Sync + 'static,
        R: Future<Output = ()> + Send,
    {
        self.options
            .notification_handler
            .get_or_insert_default()
            .subscribe(event, handler);
    }

    /// Removes the handler registered for the notification method `event`, if there is one.
    ///
    /// # Example
    /// ```no_run
    /// use neva::Client;
    ///
    /// let mut client = Client::new();
    ///
    /// client.subscribe("notifications/message", |_| async {});
    /// client.unsubscribe("notifications/message");
    /// ```
    pub fn unsubscribe(&mut self, event: impl AsRef<str>) {
        if let Some(notification_handler) = &self.options.notification_handler {
            notification_handler.unsubscribe(event);
        }
    }
}
