//! Receives inbound email in Laravel Rust, as beyondcode/laravel-mailbox does for PHP.
//!
//! [`MailboxServiceProvider`] registers a webhook, `POST /laravel-mailbox/{driver}`, for Mailgun,
//! Postmark, Amazon SES, SendGrid and Resend, and a `local` one for development. Each checks the
//! provider's signature, or the credentials in its URL, and parses the email into an
//! [`InboundEmail`]. The [`Mailbox`] routes send it to the handlers whose `from`, `to`, `cc` or
//! `subject` pattern it matches, such as `{user}@example.com`, with the pattern's [`Params`], and
//! to the fallbacks and catch-alls. A route can run on the queue. [`receive`] sends a built email
//! through the routes, as in a test.
//!
//! With the `database` feature, each email can be kept in `mailbox_inbound_emails`, and
//! `mailbox:clean` deletes those older than the retention.

mod auth;
#[cfg(feature = "database")]
mod command;
mod config;
mod email;
mod handler;
mod job;
mod local;
mod mailbox;
mod mailgun;
mod params;
mod pattern;
mod postmark;
mod provider;
mod resend;
mod sendgrid;
mod ses;
mod sns;
#[cfg(feature = "database")]
mod storage;
mod webhook;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

pub use config::MailboxConfig;
pub use email::{Address, Attachment, InboundEmail};
pub use handler::{FromEmail, Handler};
pub use job::HandleEmail;
pub use mailbox::{Mailbox, Route, receive};
pub use params::Params;
pub use provider::MailboxServiceProvider;
#[cfg(feature = "database")]
pub use storage::TABLE;
pub use webhook::webhook;
