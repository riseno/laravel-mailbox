# laravel-mailbox

Receive inbound email from Mailgun, Postmark, Amazon SES, SendGrid, Resend and Cloudflare Email Routing in [Laravel Rust](https://laravel.com/rust), and route it to your handlers.

## Why

Each provider posts the emails it receives to a webhook, in its own format and with its own signature. This crate checks the signature, parses every provider's payload into one `InboundEmail`, and routes it by sender, recipient or subject, as [beyondcode/laravel-mailbox](https://github.com/beyondcode/laravel-mailbox) does for PHP.

## Requirements

- Rust 1.99 or newer
- `laravel-rust` 0.7.0. For `laravel-rust` 0.5, use `laravel-mailbox = "0.5"`; for `laravel-rust` 0.4, use `laravel-mailbox = "0.4"`; for `laravel-rust` 0.3, use `laravel-mailbox = "0.2"`; for 0.2, use `"0.1"`.

## Install

```toml
laravel-mailbox = "0.6"
```

## At a glance

```rust
// Register the provider with your routes (src/app.rs)
providers.add(MailboxServiceProvider::new(mailboxes::routes));
// ...or with routes that read the config
providers.add(MailboxServiceProvider::with_config(|mailbox, config| { /* .. */ }));

// Route emails (src/mailboxes.rs)
mailbox.to("support@example.com", support);
mailbox.to("{team}+{ticket}@example.com", reply);
mailbox.from("{user}@partner.example", partner);
mailbox.subject("Order {id}", order).queued(); // runs on the queue
mailbox.fallback(unknown);                     // when no route matched
mailbox.catch_all(audit);                      // every email, last

// Handle them: the email, then Params, Inject or Section
async fn reply(email: InboundEmail, Params((team, ticket)): Params<(String, u64)>) {}

// Read them
email.header("X-Spam-Score");
email.passes_spam_check(); // SES's signed verdict
email.passes_dmarc_check(); // SES's or Cloudflare's
let InboundEmail { from, to, cc, subject, text, html, attachments, .. } = email;
InboundEmail::from_mime(raw); // parses a saved message

// Test them: send a built email through the routes
laravel_mailbox::receive(email).await?;
```

Each provider posts to `POST /laravel-mailbox/{driver}`, where `driver` is `mailgun`, `postmark`, `ses`, `sendgrid`, `resend`, `cloudflare` or `local`. Every type, config key, response and column is in the [reference](docs/api.md).

## Contents

- [Route emails](#route-emails)
- [Routes that read the config](#routes-that-read-the-config)
- [Forwarded emails](#forwarded-emails)
- [Write a handler](#write-a-handler)
- [Read the email](#read-the-email)
- [Verdicts](#verdicts)
- [Duplicate emails](#duplicate-emails)
- [Connect a provider](#connect-a-provider)
- [Cloudflare Email Routing](#cloudflare-email-routing)
- [Develop locally](#develop-locally)
- [Test your mailboxes](#test-your-mailboxes)
- [Store emails](#store-emails)
- [Register the webhook yourself](#register-the-webhook-yourself)
- [Not supported yet](#not-supported-yet)
- [Testing the crate](#testing-the-crate)

## Route emails

Write your routes as a function, as a route file is, and give it to the service provider.

```rust
// src/app.rs
.with_providers(|providers| {
    providers.add(laravel_mailbox::MailboxServiceProvider::new(mailboxes::routes));
})
```

```rust
// src/mailboxes.rs
use laravel_mailbox::Mailbox;

pub fn routes(mailbox: &mut Mailbox) {
    mailbox.to("support@example.com", support);
    mailbox.to("{team}+{ticket}@example.com", reply);
    mailbox.from("{user}@partner.example", partner);
    mailbox.cc("archive@example.com", archive);
    mailbox.subject("Order {id}", order).queued();
    mailbox.fallback(unknown);
    mailbox.catch_all(audit);
}
```

| Method | Matches |
| --- | --- |
| `from(pattern, handler)` | The `From` address |
| `to(pattern, handler)` | One of the envelope's recipients, such as a `Bcc` address, then a `To` address, then a `Cc` address |
| `cc(pattern, handler)` | A `Cc` address |
| `subject(pattern, handler)` | The subject |
| `fallback(handler)` | Every email that no route above matched |
| `catch_all(handler)` | Every email, after its other routes |

- A pattern matches the whole address or subject, whatever its case. Each `{name}` matches one or more characters, as few as it can, and the rest matches itself.
- An email runs every route it matches, in the order you added them, each with the parameters of the first address that matched. When it matches none, the fallbacks run. The catch-alls always run, last.
- A handler's error stops the routes after it, and the webhook responds with it, so the provider sends the email again.
- `queued()` runs the handler as a job on your queue, so a slow handler doesn't hold up the webhook. The job carries the whole email, attachments too, so mind your queue's message size: SQS takes 256 KB. Workers find the route by its position, so deploy them with the same routes as the web server.

## Routes that read the config

`MailboxServiceProvider::new` runs your routes when you add the provider, before the config exists. For a pattern built from your config, such as the domain your addresses are on, use `with_config`. Its routes take the final config too, as `with_routing`'s do, and run when the provider registers.

```rust
providers.add(MailboxServiceProvider::with_config(|mailbox, config| {
    let domain = &config.section::<Families>().domain;
    mailbox.to(&format!("{{slug}}@{domain}"), family);
}));
```

The provider keeps the routes until it registers, so they're a `Fn + Send + Sync + 'static`.

## Forwarded emails

A `to` route matches the envelope's recipients first, the addresses the provider delivered the email to, and then the `To` and `Cc` headers. A forwarded email keeps the original's headers. When Gmail forwards `parent@gmail.com`'s mail to `smith@example.com`, the email still says `To: parent@gmail.com`, and maybe another of your addresses too, and only the envelope says `smith@example.com`. Every provider reports the envelope. The `local` driver has none, so its emails match their headers.

## Write a handler

A handler is an async function that takes the `InboundEmail`, then any of the arguments below, and returns `()` or `laravel::Result<()>`.

```rust
use laravel::container::Inject;
use laravel_mailbox::{InboundEmail, Params};

use crate::services::Tickets;

async fn support(email: InboundEmail, tickets: Inject<Tickets>) -> laravel::Result<()> {
    tickets.open(&email).await
}

async fn reply(email: InboundEmail, Params((team, ticket)): Params<(String, u64)>) {
    tracing::info!(team, ticket, attachments = email.attachments.len(), "A reply to a ticket");
}
```

| Argument | Gives |
| --- | --- |
| `Params<T>` | The pattern's parameters: one value, a tuple in the pattern's order, or a struct whose fields name them. One that doesn't parse, such as `Order abc` for a `u64`, fails the handler |
| `Inject<T>` | A service, as a job or a listener takes it |
| `Section<T>` | A config section |

## Read the email

Every provider's payload becomes the same `InboundEmail`, with public fields.

```rust
let sender = email.from.as_ref().map(|from| from.email.as_str());
let spam_score = email.header("X-Spam-Score");
for attachment in &email.attachments {
    tracing::info!(content_type = attachment.content_type, size = attachment.content.len(), "An attachment");
}
```

Raw messages are parsed with [mail-parser](https://crates.io/crates/mail-parser), including the Chinese, Japanese and Korean character sets, and `InboundEmail::from_mime(bytes)` parses one yourself. The [reference](docs/api.md#the-email) lists every field.

## Verdicts

Amazon SES checks each email for spam and viruses, and checks its SPF, DKIM and DMARC. The `ses` driver keeps the verdicts from SES's signed notification in `email.verdicts`. Cloudflare Email Routing checks SPF, DKIM and DMARC but doesn't scan for spam or viruses, and the `cloudflare` driver keeps its results.

```rust
use laravel_mailbox::{DmarcPolicy, InboundEmail, Verdict};

async fn family(email: InboundEmail) {
    if !email.passes_spam_check() || !email.passes_virus_check() {
        return;
    }
    // DMARC failed, and the sender's domain asks for such mail to be rejected.
    let spoofed = email.verdicts.as_ref().is_some_and(|verdicts| {
        verdicts.dmarc == Some(Verdict::Fail) && verdicts.dmarc_policy == Some(DmarcPolicy::Reject)
    });
}
```

- `passes_spam_check`, `passes_virus_check`, `passes_spf_check`, `passes_dkim_check` and `passes_dmarc_check` are `true` only for SES's `PASS`. `GRAY`, which means SES couldn't tell, `PROCESSING_FAILED` and `DISABLED` don't pass.
- For `cloudflare`, `spam` and `virus` are always `None`, so `passes_spam_check` and `passes_virus_check` are always `false`. Don't drop Cloudflare mail on them, as the example above would.
- Cloudflare's results come from the message's first `Authentication-Results` field, which Cloudflare prepends, and only when its `authserv-id` is `mx.cloudflare.net`, as Cloudflare advises. A sender can write such a field too, but only below Cloudflare's, so the later ones are never read. Without that first field, `verdicts` is `None`. `pass` reads as `PASS`, `fail` and `policy` as `FAIL`, `softfail`, `neutral` and `none` as `GRAY`, and `temperror` and `permerror` as `PROCESSING_FAILED`.
- DKIM passes when one of the email's signatures verified, whatever its domain, and SPF is the `MAIL FROM` check when Cloudflare reports one. DMARC is the check that the sender's domain is the `From` domain.
- The other drivers leave `verdicts` as `None`, so every check is `false`. The verdicts are never read from headers a sender can write, such as `X-SES-Spam-Verdict`.
- A status SES adds later is read as `None` rather than refusing the email.

## Duplicate emails

A handler can get the same email twice: a provider posts it again when your webhook fails or is slow to answer, and SNS delivers at least once. Skip an email you already handled, by a key:

```rust
let id = email
    .ses_message_id
    .as_deref()
    .or(email.message_id.as_deref())
    .or(email.cloudflare_delivery_id.as_deref());
let key = (email.recipients.first(), id);
```

- `ses_message_id` is the ID SES gave the email, from its signed notification. Every SES email has one, even one without a `Message-ID`, and it comes first because SES assigns it, while a sender writes its own `Message-ID`. The other drivers leave it `None`.
- The recipient is in the key because the `cloudflare` driver gets an email once for each of your addresses it was sent to, with the same `Message-ID`, as Cloudflare advises.
- `cloudflare_delivery_id` is the ID the Worker gave one post. A post sent again has the same one, but when the sending server retries after a temporary failure, the Worker makes a new delivery with a new ID. So it's the key only for an email without a `Message-ID`.
- Write the key in the same transaction as the handler's work, in a column with a unique index, and return early when it's already there. Writing it first, as with `cache::add`, would skip the provider's retry when the handler then fails, and the email would be lost.
- The `ses`, `mailgun`, `sendgrid` and `cloudflare` drivers refuse a post signed longer ago than their tolerance (`MAILBOX_SES_TOLERANCE`, `MAILBOX_MAILGUN_TOLERANCE`, `MAILBOX_SENDGRID_TOLERANCE` and `MAILBOX_CLOUDFLARE_TOLERANCE`), so a kept one can't be sent again later. Within that window, only the key catches it, and so it does for Postmark and for SendGrid without a security policy, which sign nothing.

## Connect a provider

Point the provider at its webhook and set its secret. Until the secret is set, the webhook responds `404`.

| Provider | Webhook URL | Secret |
| --- | --- | --- |
| Mailgun | `https://your-app.com/laravel-mailbox/mailgun/mime` | `MAILBOX_MAILGUN_SIGNING_KEY` |
| Postmark | `https://your-app.com/laravel-mailbox/postmark` | `MAILBOX_HTTP_USERNAME` and `MAILBOX_HTTP_PASSWORD`, or `MAILBOX_HTTP_TOKEN` |
| Amazon SES | `https://your-app.com/laravel-mailbox/ses` | `MAILBOX_SES_TOPIC_ARN` |
| SendGrid | `https://your-app.com/laravel-mailbox/sendgrid` | `MAILBOX_SENDGRID_VERIFICATION_KEY`, Postmark's credentials, or both |
| Resend | `https://your-app.com/laravel-mailbox/resend` | `MAILBOX_RESEND_WEBHOOK_SECRET` and `RESEND_API_KEY` |
| Cloudflare Email Routing | `https://your-app.com/laravel-mailbox/cloudflare`, the Worker's `WEBHOOK_URL` | `MAILBOX_CLOUDFLARE_SECRET`, the Worker's secret too. See [Cloudflare Email Routing](#cloudflare-email-routing) |

```ini
MAILBOX_MAILGUN_SIGNING_KEY=your-webhook-signing-key
```

**Mailgun.** In **Send → Receiving → Routes**, create a route that forwards to the URL above. A URL that ends in `mime` carries the raw message. A forward to `/laravel-mailbox/mailgun`, or `store(notify="https://your-app.com/laravel-mailbox/mailgun")`, sends the parts Mailgun parsed instead. The signing key is the **HTTP webhook signing key** in **Settings → API Security**, not your API key. Mailgun's signature covers its `timestamp` and `token` but not the email, so a post signed more than `MAILBOX_MAILGUN_TOLERANCE` seconds from now, a day by default, is refused. Mailgun retries a failed post for eight hours.

**Postmark.** In your server's inbound stream, open **Settings** and set the **Webhook URL** with the credentials in it, `https://postmark:a-long-password@your-app.com/laravel-mailbox/postmark`, or a token as its last segment, `https://your-app.com/laravel-mailbox/postmark/a-long-random-token`. Check **Include raw email content in JSON payload**; without it, the email is built from Postmark's JSON fields. Postmark signs nothing, so the credentials are its only check.

**Amazon SES.** Verify your domain for receiving, then create a receipt rule that publishes to an SNS topic with the Base64 encoding, for emails up to 150 KB, or delivers to an S3 bucket with an SNS topic, for emails up to 40 MB. Subscribe the URL above to the topic over HTTPS, with raw message delivery off; the webhook confirms the subscription itself. For the S3 action, set `MAILBOX_SES_DISK` to a disk whose root is the bucket's root, which needs `laravel-rust`'s `s3` feature. Messages from topics not in `MAILBOX_SES_TOPIC_ARN`, a comma-separated list, are refused, because anyone can make SNS sign a message for a topic of their own. So is a message sent more than `MAILBOX_SES_TOLERANCE` seconds from now, an hour by default, so a notification can't be posted again later. SNS retries a delivery for at most an hour, with the time it signed, so a lower tolerance can refuse a late retry.

**SendGrid.** In **Settings → Inbound Parse**, add your receiving domain and the URL above, and check **POST the raw, full MIME message**; without it, the email is built from the parts SendGrid parsed, read as UTF-8. Attach a security policy with signature verification to the parse setting, and set its public key. A post signed more than `MAILBOX_SENDGRID_TOLERANCE` seconds from now, three days by default, is refused; SendGrid retries a failed post for three days. Instead, or as well, you may put credentials or a token in the URL, as for Postmark.

**Resend.** Turn on receiving for your domain, add a webhook for the `email.received` event at the URL above, and set its signing secret. The webhook carries only the email's metadata, so the email is fetched from Resend's API with `RESEND_API_KEY`, or with `MAILBOX_RESEND_API_KEY` when the mailer's key can't read received emails. Other events are ignored.

The provider registers `POST /laravel-mailbox/{driver}/{token?}` outside the `web` group, so it has no session and no CSRF check: the provider's signature, or the credentials in the URL, take the token's place. `MAILBOX_PATH` changes the prefix. The route reads the body itself, up to 64 MB, so a signature is checked against the exact bytes the provider signed and `TrimStrings` doesn't touch an email's text. The [reference](docs/api.md#provider-checks) has how each request is checked, and every response.

## Cloudflare Email Routing

Email Routing hands each email to a Worker rather than posting it, so the crate has one, with no dependencies: [`cloudflare/worker.js`](cloudflare/worker.js) and [`cloudflare/wrangler.toml`](cloudflare/wrangler.toml). It posts the raw message to `/laravel-mailbox/cloudflare` with the envelope's sender and recipient, a timestamp and a UUID for the delivery, and signs them and the body with HMAC-SHA256, keyed with a secret your app shares.

1. Your domain's DNS has to be on Cloudflare. In the dashboard, open **Compute → Email Service → Email Routing**, select **Onboard Domain** and choose the domain. Email Routing adds three MX records, `route1`, `route2` and `route3.mx.cloudflare.net`, an SPF record, `v=spf1 include:_spf.mx.cloudflare.net ~all`, and a DKIM record at `cf2024-1._domainkey`. It refuses a domain with another provider's MX records, so remove those first, and merge an SPF record you already have.
2. Make a secret, such as with `openssl rand -hex 32`, and set it as `MAILBOX_CLOUDFLARE_SECRET` in your app.
3. Copy the `cloudflare` folder, and in its `wrangler.toml`, set `WEBHOOK_URL` to your webhook and `addresses` to the addresses the Worker receives. Then, from that folder:

   ```shell
   npx wrangler secret put MAILBOX_CLOUDFLARE_SECRET
   npx wrangler deploy
   ```

   The deploy makes an Email Routing rule for each address that sends it to the Worker. `*@your-app.com` is the catch-all rule, for every address on the domain without a rule of its own, and `family@your-app.com` is a rule for one address. Or leave `addresses` out and make the rules in **Email Routing → Routing Rules**, with the action **Send to a Worker**.

`WEBHOOK_URL`'s host has to be one your app trusts, `APP_URL`'s host or a subdomain of it, or Laravel's `TrustHosts` answers every post with `400`.

The Worker's answer to Cloudflare depends on your app's:

| Your app answers | The Worker | The sender |
| --- | --- | --- |
| `2xx` | Returns | Is told the email was delivered |
| `413`, when the email is over `MAILBOX_CLOUDFLARE_MAX_SIZE` | Calls `setReject("Message too large")` | Gets a bounce |
| `422`, such as from a handler that returns `Err(laravel::abort(422))` | Calls `setReject("Message refused")` | Gets a bounce |
| Anything else, a redirect, nothing within 30 seconds, or a network error | Throws | Gets a temporary failure, and its server retries later |

Cloudflare doesn't queue or retry an email itself: a thrown error becomes a temporary SMTP failure, and the sending server retries on its own schedule, often for days. A wrong or missing secret (`403` or `404`), an untrusted host (`400`) or an app that's down holds the mail rather than bouncing it, and `npx wrangler tail` shows the errors.

The Worker reads each message whole before posting it, since the signature covers the body and goes in a header, which `fetch` sends before the body. That's at most 25 MiB, Email Routing's limit, in a Worker's 128 MB. Reading and hashing 25 MiB took about 20 ms on a laptop, more than the Workers Free plan's 10 ms, so on that plan a large email can fail, and its sender retries, until it bounces. Use Workers Paid for large attachments.

What you get, and what you don't:

- Each post has one envelope recipient, in `recipients`, since Email Routing runs the Worker once for each. An email sent to two of your addresses runs your routes twice, once for each address.
- `verdicts` has Cloudflare's SPF, DKIM and DMARC results, as [Verdicts](#verdicts) describes. Cloudflare doesn't scan for spam or viruses, so `spam` and `virus` are `None`, and the driver doesn't read the sender's DMARC policy, so `dmarc_policy` is `None` too.
- Before the Worker runs, Cloudflare rejects mail that fails the sender's DMARC policy, mail that passes neither SPF nor DKIM, and mail from senders on its block lists.
- `cloudflare_delivery_id` is the Worker's UUID for the post, and `raw` is the message as Cloudflare received it.

To try the Worker locally, put `MAILBOX_CLOUDFLARE_SECRET=...` in a `.dev.vars` file beside it, run `npx wrangler dev --var WEBHOOK_URL:http://localhost:8000/laravel-mailbox/cloudflare` with your app on `APP_ENV=local`, and post a raw message that has a `Message-ID` to `http://localhost:8787/cdn-cgi/local/email?from=you@example.com&to=family@your-app.com`. Locally, the message has no `Authentication-Results` from Cloudflare, so it has no verdicts.

## Develop locally

With `APP_ENV=local`, the `local` driver takes a raw message posted by hand.

```shell
curl --data-binary @message.eml http://localhost:8000/laravel-mailbox/local
```

In any other environment, it responds `404`. The webhooks log each email they receive at `info`, with its driver and the SHA-256 of its `Message-ID` but no address or subject, and each refused request at `warn` with the reason. With `laravel_mailbox=debug` in `LOG_LEVEL`, they log each route they run.

## Test your mailboxes

`laravel_mailbox::receive` sends an email you built through your routes, as the webhooks do.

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

## Store emails

With the `database` feature, the crate keeps each email in a `mailbox_inbound_emails` table, as the PHP package does.

```toml
laravel-mailbox = { version = "0.6", features = ["database"] }
```

```ini
MAILBOX_STORE=true
# Optional: keep the raw messages on a disk, with their path in the table.
MAILBOX_STORE_DISK=s3
# How many days `mailbox:clean` keeps them for. The default is 7.
MAILBOX_RETENTION_DAYS=7
```

- The feature needs one of `laravel-rust`'s database drivers in your application. The provider registers the table's migration, so run `laravel migrate`.
- An email is stored once its routes ran without an error, so a retried email isn't stored twice. One whose provider sent no raw message, such as Postmark's without its raw content option, is kept without it.
- `mailbox:clean` deletes the emails older than the retention, and their files. The provider schedules it daily while storing is on.
- Read them back with `db::table(laravel_mailbox::TABLE)`, and parse `message` with `InboundEmail::from_mime`. The [reference](docs/api.md#stored-emails) lists the columns.

## Register the webhook yourself

To put the webhook in your own `web` routes, such as on another path, exclude it from CSRF protection, as for any webhook.

```rust
route
    .post("/inbound/{driver}/{token?}", laravel_mailbox::webhook)
    .without_middleware::<PreventRequestForgery>();
```

A provider's server can't send your CSRF token, so without the exemption every post gets a `403` with an `X-CSRF-Error: token-mismatch` header. The provider's own route needs no exemption.

## Not supported yet

- Fetching what Mailgun's `store()` keeps: its notify post carries attachments only as URLs, which aren't downloaded.
- Mailgun's JSON forwards, to a URL ending in `json`, and SNS's raw message delivery, which SNS doesn't sign.
- Attachments larger than your queue takes, on queued routes.
- `Mailbox::fake()`, which would record emails without running the routes. `receive` and `queue::fake()` cover most tests.
- Routing by the `Bcc` header, by a custom regex (beyondcode's `->where(..)`), or by a closure.
- A mailer that loops your application's own outgoing mail into the mailbox, as beyondcode's `log` driver does.
- A model for stored emails. Query `TABLE` instead.

## Testing the crate

`cargo test --all-features` runs the unit tests beside the code and the integration tests in `tests/`: each provider's documented payloads, each signature scheme accepted and refused, the routes and the queue, and storing in SQLite. The signatures come from throwaway keys, apart from the crate's code, and the SNS tests sign with the `openssl` command. `npm test` in `cloudflare/` tests the Worker with Node, and a unit test checks that the driver accepts the signature the Worker makes.

## License

MIT. See [LICENSE](LICENSE).
