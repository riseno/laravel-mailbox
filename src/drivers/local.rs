use crate::InboundEmail;
use crate::http::webhook::{self, Webhook};

/// A raw message posted by hand while developing, such as with
/// `curl --data-binary @message.eml http://localhost:8000/laravel-mailbox/local`. It answers only
/// when `APP_ENV` is `local`.
pub(crate) fn receive(webhook: &Webhook) -> laravel::Result<InboundEmail> {
    if !laravel::config().app.env.is_local() {
        return Err(laravel::abort(404));
    }

    webhook::mime(&webhook.body)
}
