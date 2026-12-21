use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use serde::Deserialize;

use crate::email::message_id;
use crate::http::auth;
use crate::http::webhook::{self, Form, Webhook, not_configured, rejected};
use crate::{InboundEmail, MailboxConfig};

const SIGNATURE: &str = "x-twilio-email-event-webhook-signature";
const TIMESTAMP: &str = "x-twilio-email-event-webhook-timestamp";

/// The DER of a P-256 public key's `SubjectPublicKeyInfo` before its 65-byte point.
const P256_SPKI_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// SendGrid's Inbound Parse post, a multipart form. A security policy's ECDSA signature proves
/// SendGrid sent it. Without one, its URL carries basic auth credentials or a token.
///
/// With "POST the raw, full MIME message" on, the form carries the message in `email`. Without
/// it, the form carries the parts SendGrid parsed.
pub(crate) async fn receive(
    config: &MailboxConfig,
    webhook: &Webhook,
) -> laravel::Result<InboundEmail> {
    let key = config.sendgrid_verification_key.as_deref();
    if key.is_none() && !auth::configured(config) {
        return Err(not_configured(
            "sendgrid",
            "MAILBOX_SENDGRID_VERIFICATION_KEY, or MAILBOX_HTTP_USERNAME and MAILBOX_HTTP_PASSWORD, or MAILBOX_HTTP_TOKEN",
        ));
    }
    if let Some(key) = key {
        verify(
            key,
            webhook,
            laravel::now().timestamp().as_second(),
            config.sendgrid_tolerance,
        )?;
    }
    if auth::configured(config) {
        auth::authorize("sendgrid", config, webhook)?;
    }

    let form = webhook.form().await?;
    let mut email = match form.field("email") {
        Some(raw) => webhook::mime(raw.as_bytes())?,
        None => parsed(&form),
    };
    email.recipients = form
        .field("envelope")
        .and_then(|json| serde_json::from_str::<Envelope>(json).ok())
        .map(|envelope| envelope.to)
        .unwrap_or_default();

    Ok(email)
}

/// Checks the ECDSA signature of the timestamp and the body, as SendGrid sent them, and that the
/// timestamp is within `tolerance` seconds of `now`.
fn verify(key: &str, webhook: &Webhook, now: i64, tolerance: u64) -> laravel::Result<()> {
    let spki = STANDARD.decode(key.trim()).ok();
    let point = spki
        .as_deref()
        .and_then(|spki| spki.strip_prefix(&P256_SPKI_PREFIX[..]))
        .filter(|point| point.len() == 65)
        .ok_or_else(|| {
            laravel::Error::msg(
                "MAILBOX_SENDGRID_VERIFICATION_KEY isn't a P-256 public key in base64",
            )
        })?;
    let (Some(signature), Some(timestamp)) = (webhook.header(SIGNATURE), webhook.header(TIMESTAMP))
    else {
        return Err(rejected("sendgrid", "the request isn't signed"));
    };
    let signature = STANDARD
        .decode(signature)
        .map_err(|_| rejected("sendgrid", "the signature isn't base64"))?;
    let signed = [timestamp.as_bytes(), &webhook.body].concat();

    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
        .verify(&signed, &signature)
        .map_err(|_| rejected("sendgrid", "the signature doesn't match"))?;

    let signed_at: i64 = timestamp
        .parse()
        .map_err(|_| rejected("sendgrid", "the timestamp isn't a number"))?;
    if (now - signed_at).unsigned_abs() > tolerance {
        return Err(rejected(
            "sendgrid",
            "the post was signed more than MAILBOX_SENDGRID_TOLERANCE seconds from now",
        ));
    }

    Ok(())
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    to: Vec<String>,
}

/// An entry of `attachment-info`, keyed by the file's field name.
#[derive(Deserialize)]
struct AttachmentInfo {
    #[serde(rename = "content-id")]
    content_id: Option<String>,
}

/// An email from the parts SendGrid parsed: the header block, the bodies, and the files.
fn parsed(form: &Form) -> InboundEmail {
    let mut email = form.email(form.field("headers").unwrap_or_default());
    email.text = form.field("text").map(Into::into);
    email.html = form.field("html").map(Into::into);

    let info: HashMap<String, AttachmentInfo> = form
        .field("attachment-info")
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    email.attachments = form
        .files
        .iter()
        .filter(|(field, _)| field.starts_with("attachment"))
        .map(|(field, attachment)| {
            let mut attachment = attachment.clone();
            attachment.content_id = info
                .get(field)
                .and_then(|info| info.content_id.as_deref())
                .and_then(message_id);
            attachment
        })
        .collect();

    email
}

#[cfg(test)]
mod tests {
    use laravel::axum::http::HeaderMap;
    use ring::signature::EcdsaKeyPair;

    use super::*;
    use crate::Attachment;
    use crate::common::{sendgrid_headers, sendgrid_key};

    const NOW: i64 = 1_770_920_772;

    fn signed(key: &EcdsaKeyPair, timestamp: &str, body: &[u8]) -> Webhook {
        let mut headers = HeaderMap::new();
        for (name, value) in sendgrid_headers(key, timestamp, body) {
            headers.insert(name, value.parse().unwrap());
        }

        Webhook {
            headers,
            token: None,
            body: body.to_vec().into(),
        }
    }

    #[test]
    fn a_body_signed_by_the_policys_key_is_accepted() {
        let (key, public) = sendgrid_key();

        verify(
            &public,
            &signed(&key, "1770920772", b"--xYzZY\r\n..."),
            NOW,
            60,
        )
        .unwrap();
    }

    #[test]
    fn a_tampered_or_unsigned_body_is_refused() {
        let (key, public) = sendgrid_key();
        let mut tampered = signed(&key, "1770920772", b"--xYzZY\r\n...");
        tampered.body = b"--xYzZY\r\n!!!".to_vec().into();
        assert_eq!(
            verify(&public, &tampered, NOW, 60).unwrap_err().status(),
            403
        );

        let (_, another) = sendgrid_key();
        let other_key = signed(&key, "1770920772", b"body");
        assert_eq!(
            verify(&another, &other_key, NOW, 60).unwrap_err().status(),
            403
        );

        let unsigned = Webhook {
            headers: HeaderMap::new(),
            token: None,
            body: b"body".to_vec().into(),
        };
        assert_eq!(
            verify(&public, &unsigned, NOW, 60).unwrap_err().status(),
            403
        );
    }

    #[test]
    fn a_key_that_is_not_p256_is_a_misconfiguration() {
        let (key, _) = sendgrid_key();
        let error = verify("bm90IGEga2V5", &signed(&key, "1", b"body"), NOW, 60).unwrap_err();

        assert_eq!(error.status(), 500);
    }

    #[test]
    fn a_parsed_post_gives_its_headers_bodies_and_files() {
        let mut form = Form::default();
        for (name, value) in [
            (
                "headers",
                "From: Ada Lovelace <ada@example.com>\nTo: orders@shop.example\nSubject: Order 1042\nMessage-ID: <order-1042@example.com>\n",
            ),
            ("from", "Ada Lovelace <ada@example.com>"),
            ("to", "orders@shop.example"),
            ("subject", "Order 1042"),
            ("text", "Receipt attached.\n"),
            ("html", "<p>Receipt attached.</p>"),
            ("attachments", "1"),
            (
                "attachment-info",
                r#"{"attachment1": {"filename": "receipt.pdf", "name": "receipt.pdf", "type": "application/pdf", "content-id": "<receipt@mail>"}}"#,
            ),
            (
                "envelope",
                r#"{"to":["orders@shop.example"],"from":"ada@example.com"}"#,
            ),
        ] {
            form.fields.insert(name.into(), value.into());
        }
        form.files.push((
            "attachment1".into(),
            Attachment {
                name: Some("receipt.pdf".into()),
                content_type: "application/pdf".into(),
                content_id: None,
                content: b"%PDF".to_vec(),
            },
        ));

        let email = parsed(&form);
        assert_eq!(email.from.unwrap().email, "ada@example.com");
        assert_eq!(email.to[0].email, "orders@shop.example");
        assert_eq!(email.subject.as_deref(), Some("Order 1042"));
        assert_eq!(email.message_id.as_deref(), Some("order-1042@example.com"));
        assert_eq!(email.text.as_deref(), Some("Receipt attached.\n"));
        assert_eq!(email.html.as_deref(), Some("<p>Receipt attached.</p>"));
        assert_eq!(
            email.attachments[0].content_id.as_deref(),
            Some("receipt@mail")
        );
        assert_eq!(email.raw, None);
    }
}
