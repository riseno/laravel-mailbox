use std::collections::HashMap;

use ring::hmac;

use crate::email::{message_id, oversized_address_list};
use crate::http::auth::same;
use crate::http::webhook::{self, Form, Webhook, hex, not_configured, rejected};
use crate::{InboundEmail, MailboxConfig};

/// A Mailgun route's `forward()` or `store(notify=...)` post, signed with the HTTP webhook signing
/// key.
///
/// A forward to a URL that ends in `mime` carries the raw message in `body-mime`. Any other post
/// carries the parts Mailgun parsed.
pub(crate) async fn receive(
    config: &MailboxConfig,
    webhook: &Webhook,
) -> laravel::Result<InboundEmail> {
    let Some(key) = &config.mailgun_signing_key else {
        return Err(not_configured("mailgun", "MAILBOX_MAILGUN_SIGNING_KEY"));
    };
    let form = webhook.form().await?;
    if !signed(key, &form) {
        return Err(rejected("mailgun", "the signature doesn't match"));
    }
    // The signature covers only the timestamp and the token, so a kept one would sign any body.
    let signed_at: i64 = form
        .field("timestamp")
        .and_then(|timestamp| timestamp.parse().ok())
        .ok_or_else(|| rejected("mailgun", "the timestamp isn't a number"))?;
    if (laravel::now().timestamp().as_second() - signed_at).unsigned_abs()
        > config.mailgun_tolerance
    {
        return Err(rejected(
            "mailgun",
            "the post was signed more than MAILBOX_MAILGUN_TOLERANCE seconds from now",
        ));
    }

    let mut email = match form.field("body-mime") {
        Some(mime) => webhook::mime(mime.as_bytes())?,
        None => parsed(&form),
    };
    email.recipients = form
        .field("recipient")
        .filter(|recipients| !oversized_address_list(recipients))
        .map(|recipients| {
            recipients
                .split(',')
                .map(|recipient| recipient.trim().to_owned())
                .collect()
        })
        .unwrap_or_default();

    Ok(email)
}

/// Whether `signature` is the HMAC-SHA256 of `timestamp` and `token`, keyed with the signing key.
fn signed(key: &str, form: &Form) -> bool {
    let (Some(timestamp), Some(token), Some(signature)) = (
        form.field("timestamp"),
        form.field("token"),
        form.field("signature"),
    ) else {
        return false;
    };
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()),
        format!("{timestamp}{token}").as_bytes(),
    );
    same(signature, &hex(tag.as_ref()))
}

/// An email from the parts Mailgun parsed: its headers, bodies, and attached files.
fn parsed(form: &Form) -> InboundEmail {
    let headers: Vec<(String, String)> = form
        .field("message-headers")
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let block: String = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let mut email = form.email(&block);
    email.text = form.field("body-plain").map(Into::into);
    email.html = form.field("body-html").map(Into::into);

    // `{"<logo@shop>": "attachment-2"}`
    let content_ids: HashMap<String, String> = form
        .field("content-id-map")
        .and_then(|json| serde_json::from_str::<HashMap<String, String>>(json).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|(id, field)| (field, id))
        .collect();
    email.attachments = form
        .files
        .iter()
        .filter(|(field, _)| field.starts_with("attachment-"))
        .map(|(field, attachment)| {
            let mut attachment = attachment.clone();
            attachment.content_id = content_ids.get(field).and_then(|id| message_id(id));
            attachment
        })
        .collect();

    email
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Attachment;
    use crate::common::{MAILGUN_KEY, mailgun_signature};

    fn form(fields: &[(&str, &str)]) -> Form {
        Form {
            fields: fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            files: Vec::new(),
        }
    }

    #[test]
    fn a_post_signed_with_the_key_is_accepted() {
        let token = "mailgun-test-token-of-fifty-characters-0000000001";
        let signed_form = form(&[
            ("timestamp", "1770920772"),
            ("token", token),
            ("signature", &mailgun_signature("1770920772", token)),
        ]);

        assert!(signed(MAILGUN_KEY, &signed_form));
        assert!(!signed("another-key", &signed_form));
    }

    #[test]
    fn a_tampered_or_unsigned_post_is_refused() {
        let token = "mailgun-test-token-of-fifty-characters-0000000001";
        let tampered = form(&[
            ("timestamp", "1770920773"),
            ("token", token),
            ("signature", &mailgun_signature("1770920772", token)),
        ]);

        assert!(!signed(MAILGUN_KEY, &tampered));
        assert!(!signed(
            MAILGUN_KEY,
            &form(&[("timestamp", "1770920772"), ("token", token)])
        ));
        assert!(!signed(MAILGUN_KEY, &form(&[])));
    }

    #[test]
    fn a_parsed_post_gives_its_headers_bodies_and_files() {
        let headers = serde_json::json!([
            [
                "Received",
                "by luna.mailgun.net with SMTP mgrt 8734663311733"
            ],
            ["From", "Ada Lovelace <ada@example.com>"],
            ["To", "orders@shop.example"],
            ["Cc", "charles@example.com"],
            ["Subject", "Order 1042"],
            ["Message-Id", "<order-1042@example.com>"],
            ["In-Reply-To", "<question-7@shop.example>"],
        ])
        .to_string();
        let mut post = form(&[
            ("sender", "ada@example.com"),
            ("recipient", "orders@shop.example"),
            ("from", "Ada Lovelace <ada@example.com>"),
            ("subject", "Order 1042"),
            ("body-plain", "Receipt attached.\n"),
            ("body-html", "<p>Receipt attached.</p>"),
            ("stripped-text", "Receipt attached."),
            ("attachment-count", "2"),
            ("content-id-map", r#"{"<logo@shop>": "attachment-2"}"#),
            ("message-headers", &headers),
        ]);
        let file = |name: &str, content_type: &str, content: &[u8]| Attachment {
            name: Some(name.into()),
            content_type: content_type.into(),
            content_id: None,
            content: content.to_vec(),
        };
        post.files = vec![
            (
                "attachment-1".into(),
                file("receipt.pdf", "application/pdf", b"%PDF"),
            ),
            (
                "attachment-2".into(),
                file("logo.png", "image/png", b"\x89PNG"),
            ),
        ];

        let email = parsed(&post);
        assert_eq!(
            email.from.as_ref().unwrap().name.as_deref(),
            Some("Ada Lovelace")
        );
        assert_eq!(email.to[0].email, "orders@shop.example");
        assert_eq!(email.cc[0].email, "charles@example.com");
        assert_eq!(email.subject.as_deref(), Some("Order 1042"));
        assert_eq!(email.message_id.as_deref(), Some("order-1042@example.com"));
        assert_eq!(
            email.in_reply_to.as_deref(),
            Some("question-7@shop.example")
        );
        assert_eq!(email.text.as_deref(), Some("Receipt attached.\n"));
        assert_eq!(email.html.as_deref(), Some("<p>Receipt attached.</p>"));
        assert_eq!(
            email.header("received").map(|value| &value[..7]),
            Some("by luna")
        );
        assert_eq!(email.attachments.len(), 2);
        assert_eq!(email.attachments[0].content_id, None);
        assert_eq!(
            email.attachments[1].content_id.as_deref(),
            Some("logo@shop")
        );
        assert_eq!(email.raw, None);
    }

    #[test]
    fn a_post_without_its_headers_falls_back_to_the_base_fields() {
        let email = parsed(&form(&[
            ("from", "bob@example.com"),
            ("subject", "Hi"),
            ("body-plain", "Hello"),
        ]));

        assert_eq!(email.from.unwrap().email, "bob@example.com");
        assert_eq!(email.subject.as_deref(), Some("Hi"));
        assert_eq!(email.text.as_deref(), Some("Hello"));
    }
}
