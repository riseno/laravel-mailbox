use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;

use crate::email::message_id;
use crate::http::auth;
use crate::http::webhook::{self, Webhook, not_configured};
use crate::{Address, Attachment, InboundEmail, MailboxConfig};

/// Postmark's inbound webhook, a JSON document. Postmark signs nothing, so its URL carries basic
/// auth credentials or a token.
pub(crate) fn receive(config: &MailboxConfig, webhook: &Webhook) -> laravel::Result<InboundEmail> {
    if !auth::configured(config) {
        return Err(not_configured(
            "postmark",
            "MAILBOX_HTTP_USERNAME and MAILBOX_HTTP_PASSWORD, or MAILBOX_HTTP_TOKEN",
        ));
    }
    auth::authorize("postmark", config, webhook)?;

    let payload: Payload = webhook.json()?;
    let recipients = payload.original_recipient.iter().cloned().collect();
    let mut email = match &payload.raw_email {
        Some(raw) => webhook::mime(raw.as_bytes())?,
        None => payload.into_email()?,
    };
    email.recipients = recipients;

    Ok(email)
}

/// The fields of Postmark's inbound JSON that an [`InboundEmail`] needs. `RawEmail` is there when
/// the server's "Include raw email content in JSON payload" setting is on.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Payload {
    from_full: Option<Contact>,
    #[serde(default)]
    to_full: Vec<Contact>,
    #[serde(default)]
    cc_full: Vec<Contact>,
    original_recipient: Option<String>,
    subject: Option<String>,
    text_body: Option<String>,
    html_body: Option<String>,
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default)]
    attachments: Vec<File>,
    raw_email: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Contact {
    email: String,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Header {
    name: String,
    value: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct File {
    name: Option<String>,
    content: String,
    content_type: String,
    #[serde(rename = "ContentID")]
    content_id: Option<String>,
}

impl From<Contact> for Address {
    fn from(contact: Contact) -> Self {
        Self {
            name: contact.name.filter(|name| !name.is_empty()),
            email: contact.email,
        }
    }
}

impl Payload {
    fn into_email(self) -> laravel::Result<InboundEmail> {
        let headers: Vec<_> = self
            .headers
            .into_iter()
            .map(|header| (header.name, header.value))
            .collect();
        let header = |name: &str| {
            headers
                .iter()
                .find(|(header, _)| header.eq_ignore_ascii_case(name))
                .and_then(|(_, value)| message_id(value))
        };
        let attachments = self
            .attachments
            .into_iter()
            .map(|file| {
                Ok(Attachment {
                    name: file.name,
                    content_type: file.content_type,
                    content_id: file.content_id.as_deref().and_then(message_id),
                    content: STANDARD.decode(file.content).map_err(|error| {
                        laravel::abort_with(400, format!("An attachment isn't base64: {error}"))
                    })?,
                })
            })
            .collect::<laravel::Result<_>>()?;
        let text = |body: Option<String>| body.filter(|body| !body.is_empty());

        Ok(InboundEmail {
            message_id: header("Message-ID"),
            in_reply_to: header("In-Reply-To"),
            from: self.from_full.map(Into::into),
            to: self.to_full.into_iter().map(Into::into).collect(),
            cc: self.cc_full.into_iter().map(Into::into).collect(),
            subject: self.subject,
            text: text(self.text_body),
            html: text(self.html_body),
            attachments,
            headers,
            ..InboundEmail::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Postmark's example inbound JSON, from its documentation.
    const PAYLOAD: &str = include_str!("../../tests/fixtures/postmark.json");

    #[test]
    fn postmarks_parsed_json_fills_an_email() {
        let email = serde_json::from_str::<Payload>(PAYLOAD)
            .unwrap()
            .into_email()
            .unwrap();

        assert_eq!(
            email.from,
            Some(Address {
                name: Some("John Doe".into()),
                email: "myUser@theirDomain.com".into(),
            })
        );
        assert_eq!(
            email.to[0].email,
            "451d9b70cf9364d23ff6f9d51d870251569e+ahoy@inbound.postmarkapp.com"
        );
        assert_eq!(email.to[0].name, None);
        assert_eq!(email.cc.len(), 2);
        assert_eq!(email.cc[1].name.as_deref(), Some("Another Cc"));
        assert_eq!(email.subject.as_deref(), Some("This is an inbound message"));
        assert_eq!(
            email.message_id.as_deref(),
            Some("CAGXpo2WKfxHWZ5UFYCR3H_J9SNMG+5AXUovfEFL6DjWBJSyZaA@mail.gmail.com")
        );
        assert_eq!(email.text.as_deref(), Some("[ASCII]"));
        assert_eq!(email.html.as_deref(), Some("[HTML]"));
        assert_eq!(email.header("x-spam-status"), Some("No"));
        assert_eq!(email.attachments.len(), 2);
        assert_eq!(email.attachments[0].name.as_deref(), Some("myimage.png"));
        assert_eq!(email.attachments[0].content_type, "image/png");
        assert_eq!(
            email.attachments[0].content_id.as_deref(),
            Some("myimage.png@01CE7342.75E71F80")
        );
        assert_eq!(email.attachments[0].content, b"\x89PNG");
        assert_eq!(email.attachments[1].content_id, None);
        assert_eq!(email.raw, None);
    }

    #[test]
    fn an_attachment_that_is_not_base64_is_a_bad_request() {
        let payload =
            r#"{"Attachments": [{"Name": "a", "Content": "*", "ContentType": "text/plain"}]}"#;
        let error = serde_json::from_str::<Payload>(payload)
            .unwrap()
            .into_email()
            .unwrap_err();

        assert_eq!(error.status(), 400);
    }
}
