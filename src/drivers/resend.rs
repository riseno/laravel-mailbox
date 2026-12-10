use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::http::client;
use ring::hmac;
use serde::Deserialize;

use crate::http::auth::same;
use crate::http::webhook::{self, Webhook, not_configured, rejected};
use crate::{InboundEmail, MailboxConfig};

const API: &str = "https://api.resend.com";

/// How old a signature may be, as Svix, which signs Resend's webhooks, checks it.
const TOLERANCE_SECONDS: i64 = 5 * 60;

/// Resend's `email.received` webhook, signed by Svix. It carries only the email's metadata, so
/// the email is fetched from Resend's API and its raw message downloaded. Other events give no
/// email.
pub(crate) async fn receive(
    config: &MailboxConfig,
    webhook: &Webhook,
) -> laravel::Result<Option<InboundEmail>> {
    let Some(secret) = &config.resend_webhook_secret else {
        return Err(not_configured("resend", "MAILBOX_RESEND_WEBHOOK_SECRET"));
    };
    let Some(api_key) = &config.resend_api_key else {
        return Err(not_configured("resend", "MAILBOX_RESEND_API_KEY"));
    };
    verify(secret, webhook, laravel::now().timestamp().as_second())?;

    let event: Event = webhook.json()?;
    if event.kind != "email.received" {
        return Ok(None);
    }
    let received: Received = client::get(format!("{API}/emails/receiving/{}", event.data.email_id))
        .token(api_key)
        .ensure_successful()
        .await?
        .json()?;
    let raw = client::get(received.raw.download_url)
        .ensure_successful()
        .await?;
    let mut email = webhook::mime(raw.bytes())?;
    email.recipients = event.data.to;

    Ok(Some(email))
}

/// Checks the Svix signature of the message ID, the timestamp and the body, keyed with the
/// base64 part of the `whsec_` secret.
fn verify(secret: &str, webhook: &Webhook, now: i64) -> laravel::Result<()> {
    let (Some(id), Some(timestamp), Some(signatures)) = (
        webhook.header("svix-id"),
        webhook.header("svix-timestamp"),
        webhook.header("svix-signature"),
    ) else {
        return Err(rejected("resend", "the request isn't signed"));
    };
    let sent_at: i64 = timestamp
        .parse()
        .map_err(|_| rejected("resend", "the timestamp isn't a number"))?;
    if (now - sent_at).abs() > TOLERANCE_SECONDS {
        return Err(rejected(
            "resend",
            "the signature is more than five minutes from now",
        ));
    }
    let key = STANDARD
        .decode(secret.strip_prefix("whsec_").unwrap_or(secret))
        .map_err(|_| {
            laravel::Error::msg("MAILBOX_RESEND_WEBHOOK_SECRET isn't a whsec_ signing secret")
        })?;
    let signed = [
        id.as_bytes(),
        b".",
        timestamp.as_bytes(),
        b".",
        &webhook.body,
    ]
    .concat();
    let expected = STANDARD.encode(hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, &key),
        &signed,
    ));

    // `v1,<signature> v1,<signature>`, one for each of the endpoint's current secrets.
    let matches = signatures
        .split(' ')
        .filter_map(|signature| signature.strip_prefix("v1,"))
        .any(|signature| same(signature, &expected));
    if matches {
        Ok(())
    } else {
        Err(rejected("resend", "the signature doesn't match"))
    }
}

#[derive(Debug, Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    data: EventData,
}

#[derive(Debug, Deserialize)]
struct EventData {
    email_id: String,
    #[serde(default)]
    to: Vec<String>,
}

/// The part of `GET /emails/receiving/{id}` that leads to the raw message.
#[derive(Debug, Deserialize)]
struct Received {
    raw: Raw,
}

#[derive(Debug, Deserialize)]
struct Raw {
    download_url: String,
}

#[cfg(test)]
mod tests {
    use laravel::axum::http::HeaderMap;

    use super::*;
    use crate::common::{RESEND_SECRET, svix_headers};

    const NOW: i64 = 1_800_000_000;

    fn webhook(body: &[u8], headers: &[(&'static str, String)]) -> Webhook {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, value.parse().unwrap());
        }
        Webhook {
            headers: map,
            token: None,
            body: body.to_vec().into(),
        }
    }

    #[test]
    fn a_body_signed_with_the_secret_is_accepted() {
        let body = br#"{"type":"email.received"}"#;

        verify(RESEND_SECRET, &webhook(body, &svix_headers(body, NOW)), NOW).unwrap();
        verify(
            RESEND_SECRET,
            &webhook(body, &svix_headers(body, NOW - 299)),
            NOW,
        )
        .unwrap();
    }

    #[test]
    fn a_tampered_old_or_unsigned_body_is_refused() {
        let body = br#"{"type":"email.received"}"#;
        let status = |result: laravel::Result<()>| result.unwrap_err().status();

        let tampered = webhook(br#"{"type":"email.sent"}"#, &svix_headers(body, NOW));
        assert_eq!(status(verify(RESEND_SECRET, &tampered, NOW)), 403);
        assert_eq!(
            status(verify(
                RESEND_SECRET,
                &webhook(body, &svix_headers(body, NOW - 301)),
                NOW
            )),
            403
        );
        assert_eq!(
            status(verify(
                RESEND_SECRET,
                &webhook(body, &svix_headers(body, NOW + 301)),
                NOW
            )),
            403
        );
        assert_eq!(status(verify(RESEND_SECRET, &webhook(body, &[]), NOW)), 403);
        // `whsec_` and the base64 of `another endpoint`.
        let another_endpoints = "whsec_YW5vdGhlciBlbmRwb2ludA==";
        assert_eq!(
            status(verify(
                another_endpoints,
                &webhook(body, &svix_headers(body, NOW)),
                NOW
            )),
            403
        );
    }

    #[test]
    fn the_webhook_and_the_api_response_parse() {
        let event: Event =
            serde_json::from_str(include_str!("../../tests/fixtures/resend-webhook.json")).unwrap();
        assert_eq!(event.kind, "email.received");
        assert_eq!(event.data.email_id, "56761188-7520-42d8-8898-ff6fc54ce618");
        assert_eq!(event.data.to, ["delivered@resend.dev"]);

        let received: Received =
            serde_json::from_str(include_str!("../../tests/fixtures/resend-email.json")).unwrap();
        assert!(
            received
                .raw
                .download_url
                .starts_with("https://example.resend.com/receiving/raw/")
        );
    }
}
