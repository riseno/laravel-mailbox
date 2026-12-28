# laravel-mailbox reference

Every public item is at the crate root, as `laravel_mailbox::Name`. The [README](../README.md) shows how to use them, and [docs.rs](https://docs.rs/laravel-mailbox) has the full documentation.

- [Service provider](#service-provider)
- [Routes and handlers](#routes-and-handlers)
- [The email](#the-email)
- [Configuration](#configuration)
- [Feature flags](#feature-flags)
- [Provider checks](#provider-checks)
- [Webhook responses](#webhook-responses)
- [Stored emails](#stored-emails)
- [Logging](#logging)

## Service provider

| Item | What it does |
| --- | --- |
| `MailboxServiceProvider::new(routes: impl FnOnce(&mut Mailbox))` | Registers the mailbox routes, and `POST {MAILBOX_PATH}/{driver}/{token?}` outside the `web` group, limited to 64 MB. With `database`, also the `mailbox_inbound_emails` migration and `mailbox:clean`, scheduled daily while `MAILBOX_STORE` is on |
| `MailboxServiceProvider::with_config(routes: impl Fn(&mut Mailbox, &Config) + Send + Sync + 'static)` | The same, with routes that take the final `laravel::config::Config`. They run when the provider registers, rather than when it's made |
| `webhook` | The route's handler, for registering it yourself. `driver` is `mailgun`, `postmark`, `ses`, `sendgrid`, `resend`, `cloudflare` or `local`, and `token` is the URL's last segment |
| `receive(email: InboundEmail)` | Sends an email through the mailbox, as the webhooks do, and stores it when `MAILBOX_STORE` is on. Returns `laravel::Result<()>` |

## Routes and handlers

| Item | What it does |
| --- | --- |
| `Mailbox::from(pattern, handler)` | Routes emails whose `From` address matches |
| `Mailbox::to(pattern, handler)` | Routes emails with an envelope recipient, a `To` address or a `Cc` address that matches, tried in that order, so a forwarded email takes the address it was forwarded to |
| `Mailbox::cc(pattern, handler)` | Routes emails with a `Cc` address that matches |
| `Mailbox::subject(pattern, handler)` | Routes emails whose subject matches |
| `Mailbox::fallback(handler)` | Handles the emails no `from`, `to`, `cc` or `subject` route matched |
| `Mailbox::catch_all(handler)` | Handles every email, after its other routes |
| `Route::queued()` | Runs the route's handler as a `HandleEmail` job. Each `Mailbox` method returns the `&mut Route` |
| `Handler<Args>` | An async function that takes the `InboundEmail`, then `FromEmail` arguments, and returns `()` or `laravel::Result<()>` |
| `FromEmail` | A handler argument after the email: `Params<T>`, `Inject<T>` or `Section<T>` |
| `Params<T>(pub T)` | The pattern's parameters, as one value, a tuple in the pattern's order, or a struct whose fields name them. Derefs to `T` |
| `HandleEmail { route, email, params }` | The job, named `mailbox.handle`, that runs a queued route: the route's position, the email, and the parameters by name |

A pattern that names a parameter twice, such as `{id}-{id}`, panics when its route is added.

## The email

`InboundEmail` derives `Clone`, `Default`, `PartialEq`, `Serialize` and `Deserialize`.

| Field | Holds |
| --- | --- |
| `message_id: Option<String>` | The `Message-ID`, without angle brackets |
| `in_reply_to: Option<String>` | The first ID of `In-Reply-To`, without angle brackets |
| `from: Option<Address>` | The `From` address |
| `to: Vec<Address>`, `cc: Vec<Address>` | The `To` and `Cc` addresses |
| `recipients: Vec<String>` | The envelope's recipients, as the provider reports them, such as a `Bcc` address. For `cloudflare`, the one recipient of the post |
| `subject: Option<String>` | The subject |
| `text: Option<String>`, `html: Option<String>` | The bodies, decoded to UTF-8 |
| `headers: Vec<(String, String)>` | Every header, in order, unfolded |
| `attachments: Vec<Attachment>` | The attachments, including inline images |
| `raw: Option<Vec<u8>>` | The raw MIME message, when the provider sent it |
| `verdicts: Option<Verdicts>` | SES's verdicts, from its signed notification, or Cloudflare's SPF, DKIM and DMARC results, from the first `Authentication-Results` field when its `authserv-id` is `mx.cloudflare.net`. `None` for the other drivers, and never read from a header a sender can write |
| `ses_message_id: Option<String>` | The ID SES gave the email, `mail.messageId` in its signed notification. It's the same when the notification is posted again, so dedupe on it. `None` for the other drivers |
| `cloudflare_delivery_id: Option<String>` | The UUID the Cloudflare Email Worker gave the post, which it signs. A post sent again has the same one, and a sending server's retry gets a new one. `None` for the other drivers |
| `fetched_from: Option<String>` | The mailbox that code fetched the email from, such as `sam@icloud.com`. Only code sets it, with `with_fetched_from`, and it's `None` for webhook mail |

| Item | What it does |
| --- | --- |
| `InboundEmail::from_mime(raw)` | Parses a raw MIME message, or returns `None` for bytes that aren't one |
| `InboundEmail::header(name)` | The first header with that name, whatever its case |
| `InboundEmail::with_fetched_from(mailbox)`, `fetched_from()` | Sets the mailbox that code fetched the email from, and reads it as `Option<&str>` |
| `InboundEmail::passes_spam_check()`, `passes_virus_check()`, `passes_spf_check()`, `passes_dkim_check()`, `passes_dmarc_check()` | `true` when the verdict is `PASS`, and `false` for any other verdict or none. Spam and virus are always `false` for `cloudflare`, which doesn't scan |
| `Verdicts { spam, virus, spf, dkim, dmarc, dmarc_policy }` | SES's receipt: an `Option<Verdict>` for each check, and an `Option<DmarcPolicy>` that SES gives when DMARC fails. For `cloudflare`, only `spf`, `dkim` and `dmarc` |
| `Verdict` | `Pass`, `Fail`, `Gray`, `ProcessingFailed` or `Disabled`, serialized as SES's `PASS`, `FAIL`, `GRAY`, `PROCESSING_FAILED` and `DISABLED`. It's `#[non_exhaustive]`, and a status SES adds later reads as `None`. Cloudflare's `pass` is `Pass`, `fail` and `policy` are `Fail`, `softfail`, `neutral` and `none` are `Gray`, `temperror` and `permerror` are `ProcessingFailed`, and others are `None` |
| `DmarcPolicy` | `None`, `Quarantine` or `Reject`, the sender's `p=`, serialized in lowercase |
| `Address { name: Option<String>, email: String }` | An address and its display name |
| `Address::parse_list(header)` | Parses an address list, such as `Ada Lovelace <ada@example.com>, bob@example.com`. A list over 1 MiB gives none |
| `Attachment { name, content_type, content_id, content }` | A file or inline part: the sender's file name, the MIME type, the `Content-ID` without angle brackets, and the bytes, serialized as base64 |

## Configuration

`MailboxConfig` is the `Section` the provider reads from the environment. Its `Debug` output redacts the secrets. Where a field has two variables, the first one set wins.

| Variable | Field | Default | For |
| --- | --- | --- | --- |
| `MAILBOX_PATH` | `path` | `/laravel-mailbox` | The webhook route's prefix |
| `MAILBOX_HTTP_USERNAME`, `MAILBOX_HTTP_PASSWORD` | `http_username`, `http_password` | none | Basic auth for Postmark and SendGrid |
| `MAILBOX_HTTP_TOKEN` | `http_token` | none | The URL's last segment for Postmark and SendGrid |
| `MAILBOX_MAILGUN_SIGNING_KEY`, `MAILGUN_WEBHOOK_SIGNING_KEY` | `mailgun_signing_key` | none | Mailgun |
| `MAILBOX_MAILGUN_TOLERANCE` | `mailgun_tolerance` | `86400` | How many seconds from now a Mailgun post may have been signed |
| `MAILBOX_SENDGRID_VERIFICATION_KEY` | `sendgrid_verification_key` | none | SendGrid's security policy public key, in base64 |
| `MAILBOX_SENDGRID_TOLERANCE` | `sendgrid_tolerance` | `259200` | How many seconds from now a SendGrid post may have been signed |
| `MAILBOX_SES_TOPIC_ARN` | `ses_topic_arns` | none | The SNS topics SES publishes to, comma-separated |
| `MAILBOX_SES_TOLERANCE` | `ses_tolerance` | `3600` | How many seconds from now an SNS message may have been sent |
| `MAILBOX_SES_DISK` | `ses_disk` | none | The disk on the bucket of an SES S3 action |
| `MAILBOX_RESEND_WEBHOOK_SECRET`, `RESEND_WEBHOOK_SECRET` | `resend_webhook_secret` | none | Resend's `whsec_` signing secret |
| `MAILBOX_RESEND_API_KEY`, `RESEND_API_KEY` | `resend_api_key` | none | The key that fetches Resend's received emails |
| `MAILBOX_CLOUDFLARE_SECRET` | `cloudflare_secret` | none | The secret the Cloudflare Email Worker signs with, also set as the Worker's secret |
| `MAILBOX_CLOUDFLARE_TOLERANCE` | `cloudflare_tolerance` | `300` | How many seconds from now the Worker may have signed a post |
| `MAILBOX_CLOUDFLARE_MAX_SIZE` | `cloudflare_max_size` | `26214400` | The largest message, in bytes, that `cloudflare` takes. A larger one gets `413`, before it's parsed |
| `MAILBOX_STORE` | `store` | `false` | Storing each email, with `database` |
| `MAILBOX_STORE_DISK` | `store_disk` | none | A disk for the raw messages instead of the table, with `database` |
| `MAILBOX_RETENTION_DAYS` | `retention_days` | `7` | How long `mailbox:clean` keeps emails, with `database` |

## Feature flags

| Feature | Adds |
| --- | --- |
| `database` | `TABLE`, the `mailbox_inbound_emails` migration, `mailbox:clean`, storing in `receive`, and the `MAILBOX_STORE*` and `MAILBOX_RETENTION_DAYS` settings. It needs one of `laravel-rust`'s database drivers in the application |

## Provider checks

| Driver | A request is accepted when |
| --- | --- |
| `mailgun` | Its HMAC-SHA256 signature of `timestamp` and `token` matches the signing key, and `timestamp` is within `MAILBOX_MAILGUN_TOLERANCE` seconds of now |
| `postmark` | Its basic auth credentials, its URL's token, or both, whichever are set, match |
| `ses` | Its SNS signature, version 1 (SHA-1) or 2 (SHA-256), checks out against the certificate at `SigningCertURL`, an `https` URL on an `sns.<region>.amazonaws.com` host, its topic is in `MAILBOX_SES_TOPIC_ARN`, and its `Timestamp` is within `MAILBOX_SES_TOLERANCE` seconds of now. A subscription is confirmed by visiting its `SubscribeURL`, and SES's other notifications are ignored. The receipt's verdicts fill `verdicts`, and the notification's `mail.messageId` fills `ses_message_id` |
| `sendgrid` | Its ECDSA signature of the `X-Twilio-Email-Event-Webhook-Timestamp` header and the body checks out, with the timestamp within `MAILBOX_SENDGRID_TOLERANCE` seconds of now, and its credentials or token match, whichever are set |
| `resend` | Its Svix signature matches and was made within five minutes of now. Events other than `email.received` are ignored |
| `cloudflare` | Its body is at most `MAILBOX_CLOUDFLARE_MAX_SIZE` bytes, and its `X-Mailbox-Signature` is the hex HMAC-SHA256, keyed with `MAILBOX_CLOUDFLARE_SECRET`, of the `X-Mailbox-Timestamp`, `X-Mailbox-Id`, `X-Mailbox-From` and `X-Mailbox-To` headers and the body's hex SHA-256, joined by newlines, with the timestamp within `MAILBOX_CLOUDFLARE_TOLERANCE` seconds of now. The body is the raw message, and `X-Mailbox-To`, percent-encoded, fills `recipients` |
| `local` | `APP_ENV` is `local` |

## Webhook responses

| Response | When |
| --- | --- |
| `200 OK` | The email was routed, or the request needed no routing, such as an SNS subscription confirmation |
| `400` | The payload isn't what the provider sends |
| `401` | Postmark's or SendGrid's basic auth credentials are wrong or missing |
| `403` | The signature or the URL's token is wrong or missing, or a signed post was signed outside its driver's tolerance. Nothing in the request is processed |
| `404` | The provider's secret isn't set, which the log names, or the driver is unknown, or `local` outside `APP_ENV=local` |
| `413` | The body is larger than 64 MB, or than `MAILBOX_CLOUDFLARE_MAX_SIZE` for `cloudflare` |
| `5xx` | A handler failed. The provider sends the email again later |

## Stored emails

With `database`, `TABLE` is `"mailbox_inbound_emails"`, and `mailbox:clean` deletes its rows older than `MAILBOX_RETENTION_DAYS`, with their files.

| Column | Holds |
| --- | --- |
| `id` | The row's ID |
| `message_id` | The email's `Message-ID`, up to 255 characters, indexed |
| `message` | The raw message, or null when it's on a disk or the provider sent none |
| `disk`, `path` | Where the raw message is, with `MAILBOX_STORE_DISK` |
| `created_at` | When it was stored, indexed |

## Logging

| Level | Logs |
| --- | --- |
| `info` | Each email received, with its driver and `message_id_sha256`, the SHA-256 of its `Message-ID`, and each confirmed SNS subscription. No line names an address, a subject, a body or an attachment |
| `warn` | Each refused request with the reason, and a provider whose secret isn't set |
| `debug` | Each route run, with `laravel_mailbox=debug` in `LOG_LEVEL` |
