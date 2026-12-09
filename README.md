# laravel-mailbox

Inbound email for [Laravel Rust](https://laravel.com/rust), the counterpart of [beyondcode/laravel-mailbox](https://github.com/beyondcode/laravel-mailbox) for PHP. Mailgun, Postmark, Amazon SES, SendGrid and Resend post each email they receive to a webhook in your application. The crate checks that the provider sent it, parses it into one `InboundEmail` type whichever provider it came from, and routes it to your handlers by its sender, recipients or subject, as routes send requests to handlers.

Requires Rust 1.99 or newer and `laravel-rust` 0.3.0:

```toml
laravel-mailbox = "0.2"
```

For `laravel-rust` 0.2, use `laravel-mailbox = "0.1"`.

Register the provider in `src/app.rs`, with your mailbox routes:

```rust
.with_providers(|providers| {
    providers.add(laravel_mailbox::MailboxServiceProvider::new(mailboxes::routes));
})
```

## Mailbox routes

Write the routes as a function, as a route file is:

```rust
// src/mailboxes.rs
use laravel::container::Inject;
use laravel_mailbox::{InboundEmail, Mailbox, Params};

use crate::services::Tickets;

pub fn routes(mailbox: &mut Mailbox) {
    mailbox.to("support@example.com", support);
    mailbox.to("{team}+{ticket}@example.com", reply);
    mailbox.from("{user}@partner.example", partner);
    mailbox.cc("archive@example.com", archive);
    mailbox.subject("Order {id}", order).queued();
    mailbox.fallback(unknown);
    mailbox.catch_all(audit);
}

async fn support(email: InboundEmail, tickets: Inject<Tickets>) -> laravel::Result<()> {
    tickets.open(&email).await
}

async fn reply(email: InboundEmail, Params((team, ticket)): Params<(String, u64)>) {
    tracing::info!(team, ticket, from = ?email.from, "A reply to a ticket");
}

async fn order(email: InboundEmail, Params(id): Params<u64>) -> laravel::Result<()> {
    // Slow work, such as parsing the attached invoice, on the queue...
    Ok(())
}
```

| Method | Matches |
| --- | --- |
| `from(pattern, handler)` | The `From` address |
| `to(pattern, handler)` | A `To` address, or one of the envelope's recipients, such as a `Bcc` address |
| `cc(pattern, handler)` | A `Cc` address |
| `subject(pattern, handler)` | The subject |
| `fallback(handler)` | Every email that no route above matched |
| `catch_all(handler)` | Every email, after its other routes |

A pattern matches the whole address or subject, whatever its case. Each `{name}` matches one or more characters, as few as it can, and the rest matches itself, so `support@example.com` is the address and nothing like it.

An email runs every route it matches, in the order you added them, each with the parameters of the first address that matched. When it matches none, the fallbacks run. The catch-alls always run, last.

A handler is an async function that takes the `InboundEmail`, then any of these, and returns `()` or `laravel::Result<()>`:

- `Params<T>`, the pattern's parameters, as a route handler's `Params`: one value, a tuple in the pattern's order, or a struct whose fields name them. Each parses into its type, and one that doesn't, such as `Order abc` for a `u64`, fails the handler.
- `Inject<T>` for a service, and `Section<T>` for a config section, as a job or a listener takes them.

`queued()` runs a route's handler as a job on your queue, so a slow handler doesn't hold up the webhook. The job carries the email, attachments and all, so mind your queue's message size: SQS takes 256 KB. Workers find the route by its position, so deploy them with the same routes as the web server.

## The email

`InboundEmail` has public fields:

| Field | Holds |
| --- | --- |
| `message_id`, `in_reply_to` | The `Message-ID`, and the first ID of `In-Reply-To`, without angle brackets |
| `from`, `to`, `cc` | `Address { name, email }`s |
| `recipients` | The envelope's recipients, as the provider reports them |
| `subject`, `text`, `html` | The subject and the bodies, decoded to UTF-8 |
| `headers` | Every header as `(name, value)`, in order. `email.header("X-Spam-Score")` finds one by name |
| `attachments` | `Attachment { name, content_type, content_id, content }`, including inline images |
| `raw` | The raw MIME message, when the provider sent it |

Where a provider sends the raw message, it's parsed with [mail-parser](https://crates.io/crates/mail-parser), including the Chinese, Japanese and Korean character sets. `InboundEmail::from_mime(bytes)` parses one yourself.

## Webhooks and CSRF

The provider registers one route, `POST /laravel-mailbox/{driver}/{token?}`, where `driver` is `mailgun`, `postmark`, `ses`, `sendgrid`, `resend` or `local`. `MAILBOX_PATH` changes the `/laravel-mailbox` prefix.

The route is registered with `routing.routes(..)`, outside the `web` group, so it has no session and `PreventRequestForgery` doesn't check it: a provider's server can't send your CSRF token. The provider's signature, or the credentials in the URL, take the token's place. You don't need to exclude the route from CSRF protection yourself. If you register the webhook handler `laravel_mailbox::webhook` in your own `web` routes instead, exclude it there, as for any webhook, or every post gets a `403` with an `X-CSRF-Error: token-mismatch` header:

```rust
route
    .post("/inbound/{driver}/{token?}", laravel_mailbox::webhook)
    .without_middleware::<PreventRequestForgery>();
```

The route reads the body itself, up to 64 MB, so a signature is checked against the exact bytes the provider signed and the global `TrimStrings` middleware doesn't touch an email's text.

| Response | When |
| --- | --- |
| `200 OK` | The email was routed, or the request needed no routing, such as an SNS subscription confirmation |
| `401` | Postmark's or SendGrid's basic auth credentials are wrong or missing |
| `403` | The signature or the URL's token is wrong or missing. Nothing in the request is processed |
| `404` | The provider's secret isn't set, which the log names, or the driver is unknown |
| `400` | The payload isn't what the provider sends |
| `5xx` | A handler failed. The provider sends the email again later |

## Providers

Set the secret each provider needs. Until it's set, its webhook responds `404`.

### Mailgun

In Mailgun, go to **Send → Receiving → Routes**, and create a route whose action forwards to `https://your-app.com/laravel-mailbox/mailgun/mime`. A forward to a URL that ends in `mime` carries the raw message. Forward to `/laravel-mailbox/mailgun`, or `store(notify="https://your-app.com/laravel-mailbox/mailgun")`, and Mailgun sends the parts it parsed instead, with the files attached to a forward.

Copy the **HTTP webhook signing key** from **Settings → API Security**, which isn't your API key:

```ini
MAILBOX_MAILGUN_SIGNING_KEY=your-webhook-signing-key
```

Each post is checked against the HMAC-SHA256 signature of its `timestamp` and `token`.

### Postmark

In Postmark, open your server's inbound stream, then **Settings**, and set the **Webhook URL** with basic auth credentials in it, or with a token as its last segment:

```text
https://postmark:a-long-password@your-app.com/laravel-mailbox/postmark
https://your-app.com/laravel-mailbox/postmark/a-long-random-token
```

Check **Include raw email content in JSON payload**, so the email is parsed from the raw message. Without it, the email is built from Postmark's JSON fields.

```ini
MAILBOX_HTTP_USERNAME=postmark
MAILBOX_HTTP_PASSWORD=a-long-password
# or
MAILBOX_HTTP_TOKEN=a-long-random-token
```

Postmark signs nothing, so the credentials are its only check. With both set, both are checked.

### Amazon SES

Verify your domain for receiving in SES, then create a receipt rule with one of these actions:

- **Publish to Amazon SNS topic**, with the Base64 encoding, for emails up to 150 KB. The notification carries the raw message.
- **Deliver to Amazon S3 bucket**, with an SNS topic, for emails up to 40 MB. The notification names the object, which is read from a disk on that bucket.

Subscribe `https://your-app.com/laravel-mailbox/ses` to the topic, with the HTTPS protocol and raw message delivery off. The webhook confirms the subscription itself.

```ini
MAILBOX_SES_TOPIC_ARN=arn:aws:sns:us-east-1:123456789012:inbound-email
# For the S3 action: a disk whose root is the bucket's root.
MAILBOX_SES_DISK=inbound
```

Each message's signature, version 1 (SHA-1) or 2 (SHA-256), is checked against the certificate at its `SigningCertURL`, which must be an `https` URL on an `sns.<region>.amazonaws.com` host. `MAILBOX_SES_TOPIC_ARN` takes a comma-separated list, and messages from any other topic are refused: anyone can make SNS sign a message for a topic of their own. A subscription is confirmed by visiting its `SubscribeURL` once its signature checks out, and SES's other notifications, such as the one that tests a new rule, are ignored. A disk on S3 needs `laravel-rust`'s `s3` feature in your application.

### SendGrid

In SendGrid, go to **Settings → Inbound Parse**, add your receiving domain and the URL `https://your-app.com/laravel-mailbox/sendgrid`, and check **POST the raw, full MIME message**. Without it, the email is built from the parts SendGrid parsed, and their text is read as UTF-8.

Then attach a security policy with signature verification to the parse setting, and set its public key:

```ini
MAILBOX_SENDGRID_VERIFICATION_KEY=the-policys-public-key-in-base64
```

Each post is checked against the ECDSA signature of the `X-Twilio-Email-Event-Webhook-Timestamp` header and the raw body. Instead, or as well, you may put basic auth credentials or a token in the URL, as for Postmark, with `MAILBOX_HTTP_USERNAME` and `MAILBOX_HTTP_PASSWORD` or `MAILBOX_HTTP_TOKEN`.

### Resend

In Resend, turn on receiving for your domain, then go to **Webhooks**, add the endpoint `https://your-app.com/laravel-mailbox/resend` for the `email.received` event, and copy its signing secret. Resend's webhook carries only the email's metadata, so the email is fetched from Resend's API, and its raw message downloaded, with an API key that can read received emails:

```ini
MAILBOX_RESEND_WEBHOOK_SECRET=whsec_...
RESEND_API_KEY=re_...
```

`RESEND_WEBHOOK_SECRET` works too, and `MAILBOX_RESEND_API_KEY` takes the place of `RESEND_API_KEY` when the mailer's key can't read received emails. Each event is checked against its Svix signature, and refused when it was signed more than five minutes from now. Events other than `email.received` are ignored.

### Local development

With `APP_ENV=local`, the `local` driver takes a raw message posted by hand:

```shell
curl --data-binary @message.eml http://localhost:8000/laravel-mailbox/local
```

In any other environment, it responds `404`. Each webhook logs the emails it receives at `info`, with `laravel_mailbox=debug` in `LOG_LEVEL` it logs each route it runs, and it logs each refused request at `warn` with the reason.

## Storing emails

With the `database` feature, the crate can keep each email in a `mailbox_inbound_emails` table, as the PHP package does:

```toml
laravel-mailbox = { version = "0.1", features = ["database"] }
```

The provider registers the table's migration, so run `laravel migrate`, then turn storing on:

```ini
MAILBOX_STORE=true
# Keep the raw messages on a disk, with their path in the table, rather than in it.
MAILBOX_STORE_DISK=s3
# How many days `mailbox:clean` keeps them for. The default is 7.
MAILBOX_RETENTION_DAYS=7
```

Each row has the email's `message_id`, its raw `message` or the `disk` and `path` it's on, and `created_at`. An email whose provider sent no raw message, such as Postmark's without its raw content option, is kept without one. It's stored once its routes ran without an error, so a retried email isn't stored twice. `mailbox:clean` deletes the emails older than the retention, and their files, and the provider schedules it daily while storing is on.

## Testing

`laravel_mailbox::receive` sends an email you built through your routes, as the webhooks do:

```rust
use laravel::queue;
use laravel::testing::prelude::*;
use laravel_mailbox::{Address, HandleEmail, InboundEmail};

#[laravel::test]
async fn order_emails_are_queued(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();

    laravel_mailbox::receive(InboundEmail {
        from: Some(Address { name: None, email: "ada@example.com".into() }),
        subject: Some("Order 1042".into()),
        ..InboundEmail::default()
    })
    .await?;

    queue.assert_pushed_where::<HandleEmail>(|job| job.email.subject.as_deref() == Some("Order 1042"));

    Ok(())
}
```

`InboundEmail::from_mime(include_bytes!("fixtures/order.eml"))` builds one from a saved message. To test a webhook end to end, post a provider's payload with Laravel's test client, and fake the provider's API and SNS's certificate with `client::fake()`, as `tests/webhooks.rs` does.

## Not supported yet

- Fetching what Mailgun's `store()` keeps: its notify post carries the parsed parts, and its attachments only as URLs, which aren't downloaded.
- Mailgun's JSON forwards, to a URL ending in `json`, and SNS's raw message delivery, which SNS doesn't sign.
- Attachments larger than the queue takes, for queued routes.
- A `Mailbox::fake()` that records emails without running the routes. `receive` and `queue::fake()` cover most tests.
- Routing by `Bcc`, by a pattern's custom regex (beyondcode's `->where(..)`), or by a closure, and a mailer that loops your application's own outgoing mail into the mailbox, as beyondcode's `log` driver does.
- A model to read stored emails back. Query `mailbox_inbound_emails` with `db::table(laravel_mailbox::TABLE)`, and parse `message` with `InboundEmail::from_mime`.

## Testing the crate

The unit tests sit next to the code they test: pattern matching and parameters, typed parameter parsing, every routing rule including the fallback, the catch-all and a failing handler, MIME parsing with attachments, inline images and folded headers, each provider's payload from its documentation, and each signature scheme, accepted and refused. The signatures are computed in the tests from throwaway keys, apart from the crate's code: Mailgun's HMAC, Svix's HMAC for Resend, an ECDSA key for SendGrid, and a test RSA certificate for SNS, signed with OpenSSL for both signature versions. `tests/webhooks.rs` posts to each provider's route through Laravel's test client, with Mailgun's raw and parsed forms, Postmark's basic auth and token, SendGrid's signed and parsed forms, SES's SNS and S3 actions and its subscription confirmation, and Resend's fetched email, faking SNS's certificate and Resend's API with `client::fake()`, and checks that the handler in a `web` route needs its CSRF exemption. `tests/mailbox.rs` sends built emails through the routes and the queue, and `tests/storage.rs`, with the `database` feature, stores emails in SQLite and on a fake disk and cleans them.

## License

MIT. See [LICENSE](LICENSE).
