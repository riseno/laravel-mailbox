# Changelog

## 0.3.0

- Requires `laravel-rust` 0.4.0. For `laravel-rust` 0.3, stay on 0.2.
- No other changes: the webhooks, routes and the `database` feature are the same.
- Added the packages.atomesh.io page as the crate's homepage on crates.io.

## 0.2.1

- Reorganized the source into folders and rewrote the README; no API changes.

## 0.2.0

- Requires `laravel-rust` 0.3.0. For `laravel-rust` 0.2, stay on 0.1.
- The `database` feature, the `mailbox_inbound_emails` migration and `mailbox:clean` run on Laravel's own SQLite, PostgreSQL and MySQL drivers, which replace sqlx in 0.3.0. The migration takes a `Transaction` instead of an `AnyTransaction`. Your stored emails and the table don't change.
- Laravel now refuses a post that fails its CSRF check with `403` and `X-CSRF-Error: token-mismatch`, instead of `419`. The crate's own webhook route isn't checked, as before. If you register `laravel_mailbox::webhook` in your `web` routes without its exemption, that `403` is what providers get.

## 0.1.0

- First release: webhooks for Mailgun, Postmark, Amazon SES, SendGrid and Resend, a `local` driver, mailbox routes, queued routes, and with the `database` feature, stored emails and `mailbox:clean`.
