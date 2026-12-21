//! Receives inbound email in Laravel Rust, as beyondcode/laravel-mailbox does for PHP.
//!
//! [`MailboxServiceProvider`] registers a webhook, `POST /laravel-mailbox/{driver}`, for Mailgun,
//! Postmark, Amazon SES, SendGrid, Resend and Cloudflare Email Routing, whose Email Worker is in
//! the crate's `cloudflare` folder, and a `local` one for development. Each checks the
//! provider's signature, or the credentials in its URL, and parses the email into an
//! [`InboundEmail`]. The [`Mailbox`] routes send it to the handlers whose `from`, `to`, `cc` or
//! `subject` pattern it matches, such as `{user}@example.com`, with the pattern's [`Params`], and
//! to the fallbacks and catch-alls. A route can run on the queue. [`receive`] sends a built email
//! through the routes, as in a test.
//!
//! With the `database` feature, each email can be kept in `mailbox_inbound_emails`, and
//! `mailbox:clean` deletes those older than the retention.

#[cfg(feature = "database")]
mod command;
mod config;
mod drivers;
mod email;
mod http;
mod job;
mod provider;
mod routing;
#[cfg(feature = "database")]
mod storage;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

pub use config::MailboxConfig;
pub use email::{Address, Attachment, DmarcPolicy, InboundEmail, Verdict, Verdicts};
pub use http::webhook::webhook;
pub use job::HandleEmail;
pub use provider::MailboxServiceProvider;
pub use routing::handler::{FromEmail, Handler};
pub use routing::mailbox::{Mailbox, Route, receive};
pub use routing::params::Params;
#[cfg(feature = "database")]
pub use storage::TABLE;
