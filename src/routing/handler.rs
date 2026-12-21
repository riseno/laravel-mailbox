use std::any::type_name;
use std::future::Future;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use laravel::container::{__Injectable, CallbackResult};
use serde::de::DeserializeOwned;

use crate::routing::params;
use crate::{InboundEmail, Params};

/// An argument a mailbox handler takes after the email: the route's [`Params`], a service as
/// `Inject<T>`, or a config section as `Section<T>`.
pub trait FromEmail: Sized + Send + 'static {
    #[doc(hidden)]
    fn from_email(
        params: &[(String, String)],
        handler: &'static str,
    ) -> impl Future<Output = laravel::Result<Self>> + Send;
}

impl<T: DeserializeOwned + Send + 'static> FromEmail for Params<T> {
    async fn from_email(
        params: &[(String, String)],
        handler: &'static str,
    ) -> laravel::Result<Self> {
        params::parse(params).map(Params).map_err(|error| {
            laravel::Error::msg(format!(
                "the mailbox route's parameters don't fit `{handler}`: {error}"
            ))
        })
    }
}

impl<T: __Injectable> FromEmail for T {
    fn from_email(
        _params: &[(String, String)],
        handler: &'static str,
    ) -> impl Future<Output = laravel::Result<Self>> + Send {
        T::resolve(handler)
    }
}

/// An async function that handles the emails a mailbox route matches.
///
/// It takes the [`InboundEmail`], then any [`FromEmail`] arguments, and returns `()` or
/// `laravel::Result<()>`:
///
/// ```
/// use laravel::config::Section;
/// use laravel::config::app::App;
/// use laravel_mailbox::{InboundEmail, Params};
///
/// async fn reply(email: InboundEmail, Params(id): Params<u64>, app: Section<App>) -> laravel::Result<()> {
///     tracing::info!(id, app = %app.name, attachments = email.attachments.len(), "A reply");
///
///     Ok(())
/// }
/// ```
pub trait Handler<Args>: Send + Sync + 'static {
    #[doc(hidden)]
    fn call(
        &self,
        email: InboundEmail,
        params: &[(String, String)],
    ) -> impl Future<Output = laravel::Result<()>> + Send;
}

macro_rules! handler {
    ($($arg:ident),*) => {
        impl<H, F, R, $($arg,)*> Handler<($($arg,)*)> for H
        where
            H: Fn(InboundEmail, $($arg),*) -> F + Send + Sync + 'static,
            F: Future<Output = R> + Send,
            R: CallbackResult + Send,
            $($arg: FromEmail,)*
        {
            #[allow(non_snake_case, unused_variables)]
            async fn call(&self, email: InboundEmail, params: &[(String, String)]) -> laravel::Result<()> {
                $(let $arg = $arg::from_email(params, type_name::<H>()).await?;)*
                self(email, $($arg),*).await.into_result()
            }
        }
    };
}

handler!();
handler!(A1);
handler!(A1, A2);
handler!(A1, A2, A3);
handler!(A1, A2, A3, A4);
handler!(A1, A2, A3, A4, A5);
handler!(A1, A2, A3, A4, A5, A6);

/// A handler with its argument types erased, so routes of different handlers fit in one list.
pub(crate) type BoxedHandler = Arc<
    dyn Fn(InboundEmail, Vec<(String, String)>) -> BoxFuture<'static, laravel::Result<()>>
        + Send
        + Sync,
>;

pub(crate) fn boxed<H: Handler<Args>, Args>(handler: H) -> BoxedHandler {
    let handler = Arc::new(handler);

    Arc::new(move |email, params| {
        let handler = Arc::clone(&handler);
        Box::pin(async move { handler.call(email, &params).await })
    })
}
