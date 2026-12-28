# Changelog

## 0.6.1

Released on 2026-12-28.

- **Security:** requires `mail-parser` 1.1.2 or later. Before 1.0.6, a message with a huge number of header fields or addresses made the parser allocate many times its size. It now keeps at most 65,536 header fields in a message and 1 MiB in one header block.
- **Security:** `Address::parse_list`, which also reads the `from` field Mailgun and SendGrid send beside the headers, and Mailgun's `recipient` field are left unparsed past 1 MiB, the same as a header block's limit. A 35 MB list took over 1 GB of memory.

Upgrading: there are no migrations. An email past those limits, or past mail-parser's 262,144 header values, is still received, without the fields past the limit (`from`, `to` or `subject` among them, if they come that late), and a warning is logged. `raw`, when the provider sends it, still has every field. `Address::parse_list` now gives no addresses for a list over 1 MiB, and an email with such a `from` or `recipient` field is still received, without it, with a warning logged.

## 0.6.0

Released on 2026-12-27.

- Supports `laravel-rust` 0.7.0, which it now requires. For `laravel-rust` 0.5, stay on 0.5. There is no release for `laravel-rust` 0.6.
- No changes to the API: the breaking changes of 0.6.0 and 0.7.0 don't touch this crate.

## 0.5.0

Released on 2026-12-23.

- Supports `laravel-rust` 0.5.0, which it now requires. For `laravel-rust` 0.4, stay on 0.4.
- No changes to the API: 0.5.0's breaking changes (job dispatch returning an `Option`, `retry_on_lost_connection` removed, new fields on `App`) don't touch this crate. `HandleEmail` is dispatched with the result ignored, as before.
- Laravel 0.5.0 runs a write outside a transaction again after a dropped connection. The one write here, the `database` feature's insert into `mailbox_inbound_emails`, could then store an email twice if the database committed the row before the connection dropped. The table is an archive and `message_id` isn't unique (a provider's own retry stores the email twice too), so nothing changed. Delete by `mailbox:clean` is safe to repeat.

## 0.4.0

Released on 2026-12-21.

- The `cloudflare` driver, for Cloudflare Email Routing. Email Routing hands each email to a Worker, so the crate has one, `cloudflare/worker.js` with a `wrangler.toml`, which posts the raw message to `/laravel-mailbox/cloudflare` with its envelope, a timestamp and a UUID, signed with HMAC-SHA256 and the secret in `MAILBOX_CLOUDFLARE_SECRET` (`MailboxConfig::cloudflare_secret`). The driver refuses, with `403`, a post it can't verify or one signed more than `MAILBOX_CLOUDFLARE_TOLERANCE` seconds from now (`cloudflare_tolerance`), five minutes by default, and, with `413`, a message over `MAILBOX_CLOUDFLARE_MAX_SIZE` bytes (`cloudflare_max_size`), 25 MiB by default, before parsing it. The Worker bounces an email the app answers with `413` or `422`, and leaves any other failure or no answer to the sender's server to retry. The README's "Cloudflare Email Routing" has the setup.
- The envelope recipient fills `recipients`, one for each post, and `verdicts` gets Cloudflare's SPF, DKIM and DMARC results from the message's first `Authentication-Results` field, only when its `authserv-id` is `mx.cloudflare.net`. A field a sender wrote below it is never read. Cloudflare doesn't scan for spam or viruses, so `spam` and `virus` are `None`.
- `InboundEmail::cloudflare_delivery_id`: the Worker's UUID for the post, the same when a post is sent again. Only the `cloudflare` driver sets it. Jobs that 0.3.3 queued still run, with `None`. An exhaustive `InboundEmail { .. }` literal or pattern without `..` needs the new field.
- The README's dedupe key now includes the recipient, since `cloudflare` gets an email once for each of your addresses.

Upgrading: there are no migrations. The `cloudflare` driver answers `404` until `MAILBOX_CLOUDFLARE_SECRET` is set, and an exhaustive `InboundEmail { .. }` literal or pattern needs `cloudflare_delivery_id`.

## 0.3.3

Released on 2026-12-21.

- **Security:** the `info` line for each received email named its `Message-ID` and the sender's address, so senders' addresses reached the application's logs and its error tracker's breadcrumbs. It now names the driver and `message_id_sha256`, the SHA-256 of the `Message-ID`. No other line the crate logs names an address, a subject, a body or an attachment, and the examples no longer log the sender, the subject or an attachment's name.
- **Security:** the `ses` driver accepted a signed SNS notification of any age, as often as it was posted, so anyone who kept one could have its email handled again. It now refuses, with `403`, a message whose SNS `Timestamp` is more than `MAILBOX_SES_TOLERANCE` seconds from now (`MailboxConfig::ses_tolerance`), an hour by default, which covers SNS's longest retries.
- **Security:** the `sendgrid` driver accepted a signed post of any age, and so did `mailgun`, whose signature covers only its `timestamp` and `token`, so a kept one would sign any email. They now refuse, with `403`, a post signed more than `MAILBOX_SENDGRID_TOLERANCE` seconds from now (`MailboxConfig::sendgrid_tolerance`), three days by default, or `MAILBOX_MAILGUN_TOLERANCE` (`mailgun_tolerance`), a day by default. The defaults outlast each provider's retries: three days at SendGrid and eight hours at Mailgun. Postmark, and SendGrid without a security policy, sign nothing, so there's no time to check.
- `InboundEmail::ses_message_id`: SES's `mail.messageId`, from the signed notification. Only the `ses` driver sets it. It stays the same when a notification is posted again, so an app can skip an email it already handled, even one without a `Message-ID`; the README's "Duplicate emails" shows how. Jobs that 0.3.2 queued still run, with `None`. An exhaustive `InboundEmail { .. }` literal or pattern without `..` needs the new field.

Upgrading: there are no migrations. A signed post older than its tolerance now gets `403` (`MAILBOX_SES_TOLERANCE`, `MAILBOX_SENDGRID_TOLERANCE`, `MAILBOX_MAILGUN_TOLERANCE`), and the received-email log line no longer has `message_id` or `from`.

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
