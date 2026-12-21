# Changelog

## 0.3.2

Released on 2026-12-21.

- `InboundEmail::fetched_from`: the mailbox that code fetched an email from, such as `sam@icloud.com`, for an app that fetches mail itself rather than receiving a webhook. Set it with `email.with_fetched_from(mailbox)` and read it with `email.fetched_from()`. It is `None` for webhook mail and never read from the message. Jobs that 0.3.1 queued still run, with `None`. An exhaustive `InboundEmail { .. }` literal or pattern without `..` needs the new field.

## 0.3.1

Released on 2026-12-21.

- `InboundEmail::verdicts`: the `ses` driver keeps the spam, virus, SPF, DKIM and DMARC verdicts and the DMARC policy from SES's signed notification, as `Verdicts`, `Verdict` and `DmarcPolicy`. `passes_spam_check()`, `passes_virus_check()`, `passes_spf_check()`, `passes_dkim_check()` and `passes_dmarc_check()` read them. The other drivers leave `verdicts` as `None`. Jobs that 0.3.0 queued still run, with no verdicts. An exhaustive `InboundEmail { .. }` literal or pattern without `..` needs the new field.
- `MailboxServiceProvider::with_config(|mailbox, config| ..)`: routes that read the final config, such as `{slug}@` a domain from your own section. `new` is unchanged.
- **Behaviour change:** a `to` route matches the envelope's recipients first, then the `To` addresses, then the `Cc` addresses. It used to try `To` before the envelope, and never `Cc`. A forwarded email, whose headers still name the original recipient, now takes the address it was forwarded to. A route whose pattern matches both a header address and an envelope recipient gets the envelope recipient's parameters, and a `to` route now also runs for an email whose only matching address is in `Cc`.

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
