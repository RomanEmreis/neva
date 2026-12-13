//! The [`Dc`] extractor.

use crate::app::handler::{FromHandlerParams, HandlerParams};
use crate::error::{Error, ErrorCode};
use crate::types::{
    RequestParamsMeta, helpers::extract::RequestArgument, resource::ResourceArgument,
};
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
};

/// A service of type `T` taken from the dependency container by a handler argument.
///
/// `Dc` stands for Dependency Container. It dereferences to `T`; a mutable dereference clones
/// `T` first when the instance is shared. A handler taking a `Dc<T>` for a `T` nobody
/// registered fails, and the request is answered with an internal error.
///
/// # Example
/// ```no_run
/// use neva::{App, di::Dc};
///
/// #[derive(Default, Clone)]
/// struct Greeter {
///     greeting: &'static str,
/// }
///
/// let mut app = App::new()
///     .add_singleton(Greeter { greeting: "Hello" });
///
/// app.map_tool("greet", |name: String, greeter: Dc<Greeter>| async move {
///     format!("{}, {name}!", greeter.greeting)
/// })
/// .with_arg_names(["name"]);
/// ```
#[derive(Debug, Clone)]
pub struct Dc<T: Send + Sync>(Arc<T>);

impl<T: Send + Sync> Deref for Dc<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone + Send + Sync> DerefMut for Dc<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

impl<T: Send + Sync> Dc<T> {
    /// Returns the shared instance as an [`Arc`].
    #[inline]
    pub fn into_inner(self) -> Arc<T> {
        self.0
    }
}

impl<T: Send + Sync + Clone> Dc<T> {
    /// Returns a clone of the instance.
    #[inline]
    pub fn cloned(&self) -> T {
        self.0.as_ref().clone()
    }
}

impl<T: Send + Sync + 'static> ResourceArgument for Dc<T> {
    type Error = Error;

    #[inline]
    fn extract(payload: crate::types::resource::Payload<'_>) -> Result<Self, Self::Error> {
        make_dc(payload.expect_meta().as_ref())
    }

    #[inline]
    fn source() -> crate::types::resource::Source {
        crate::types::resource::Source::Meta
    }
}

impl<T: Send + Sync + 'static> RequestArgument for Dc<T> {
    type Error = Error;

    #[inline]
    fn extract(payload: crate::types::helpers::extract::Payload<'_>) -> Result<Self, Self::Error> {
        make_dc(payload.expect_meta().as_ref())
    }

    #[inline]
    fn source() -> crate::types::helpers::extract::Source {
        crate::types::helpers::extract::Source::Meta
    }
}

impl<T: Send + Sync + 'static> FromHandlerParams for Dc<T> {
    #[inline]
    fn from_params(params: &HandlerParams) -> Result<Self, Error> {
        match params {
            HandlerParams::Request(context, _) => context.resolve_shared().map(Dc),
            _ => Err(Error::new(
                ErrorCode::InternalError,
                "invalid handler parameters",
            )),
        }
    }
}

#[inline(always)]
fn make_dc<T: Send + Sync + 'static>(meta: Option<&RequestParamsMeta>) -> Result<Dc<T>, Error> {
    meta.and_then(|meta| meta.context.as_ref())
        .ok_or(Error::new(ErrorCode::InvalidParams, "Missing MCP context"))?
        .resolve_shared()
        .map(Dc)
}
