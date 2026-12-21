use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt::Write as _;

use laravel::axum::body::{Bytes, to_bytes};
use laravel::axum::extract::Request;
use laravel::axum::http::{HeaderMap, header};
use laravel::config::Section;
use laravel::routing::Params;
use ring::digest;
use serde::de::DeserializeOwned;

use crate::drivers::{cloudflare, local, mailgun, postmark, resend, sendgrid, ses};
use crate::{Address, Attachment, InboundEmail, MailboxConfig};

/// The largest webhook body, and the largest message read from an SES bucket. It leaves room for
/// the providers' largest emails, 35 MB at Postmark and 40 MB at SES, once in base64.
pub(crate) const MAX_BODY: usize = 64 * 1024 * 1024;

/// `POST {path}/{driver}/{token?}`: checks that the provider sent the email, parses it, and
/// routes it through the mailbox.
///
/// The body is read here, unparsed, so a signature is checked against the bytes the provider
/// signed, and the global `TrimStrings` middleware never touches an email's text.
pub async fn webhook(
    Params((driver, token)): Params<(String, Option<String>)>,
    config: Section<MailboxConfig>,
    request: Request,
) -> laravel::Result<&'static str> {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| laravel::abort(413))?;
    let webhook = Webhook {
        headers: parts.headers,
        token,
        body,
    };

    let email = match driver.as_str() {
        "mailgun" => Some(mailgun::receive(&config, &webhook).await?),
        "postmark" => Some(postmark::receive(&config, &webhook)?),
        "sendgrid" => Some(sendgrid::receive(&config, &webhook).await?),
        "ses" => ses::receive(&config, &webhook).await?,
        "resend" => resend::receive(&config, &webhook).await?,
        "cloudflare" => Some(cloudflare::receive(&config, &webhook)?),
        "local" => Some(local::receive(&webhook)?),
        _ => return Err(laravel::abort(404)),
    };
    if let Some(email) = email {
        // Nothing that names the sender or the recipients goes to the log, which reaches error
        // trackers too. The Message-ID's hash still ties the line to the email.
        let message_id_sha256 = email
            .message_id
            .as_ref()
            .map(|id| hex(digest::digest(&digest::SHA256, id.as_bytes()).as_ref()));
        tracing::info!(driver, message_id_sha256, "Received an inbound email");
        crate::receive(email).await?;
    }

    Ok("OK")
}

/// A webhook's request, read whole.
pub(crate) struct Webhook {
    pub(crate) headers: HeaderMap,
    /// The URL's last segment, after the driver.
    pub(crate) token: Option<String>,
    pub(crate) body: Bytes,
}

impl Webhook {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    pub(crate) fn json<T: DeserializeOwned>(&self) -> laravel::Result<T> {
        serde_json::from_slice(&self.body).map_err(|error| {
            laravel::abort_with(400, format!("The body isn't the JSON expected: {error}"))
        })
    }

    /// The body's fields and files, from a URL-encoded or a multipart form.
    pub(crate) async fn form(&self) -> laravel::Result<Form> {
        let content_type = self
            .header(header::CONTENT_TYPE.as_str())
            .unwrap_or_default();
        let Ok(boundary) = multer::parse_boundary(content_type) else {
            return Ok(Form {
                fields: url::form_urlencoded::parse(&self.body)
                    .into_owned()
                    .collect(),
                files: Vec::new(),
            });
        };

        let body = self.body.clone();
        let mut multipart = multer::Multipart::new(
            futures_util::stream::once(async move { Ok::<_, Infallible>(body) }),
            boundary,
        );
        let mut form = Form::default();
        while let Some(field) = multipart.next_field().await.map_err(bad_form)? {
            let name = field.name().unwrap_or_default().to_owned();
            match field.file_name().map(str::to_owned) {
                Some(file_name) => {
                    let content_type = field.content_type().map_or_else(
                        || "application/octet-stream".to_owned(),
                        ToString::to_string,
                    );
                    let content = field.bytes().await.map_err(bad_form)?.to_vec();
                    form.files.push((
                        name,
                        Attachment {
                            name: Some(file_name).filter(|name| !name.is_empty()),
                            content_type,
                            content_id: None,
                            content,
                        },
                    ));
                }
                None => {
                    // ponytail: text fields are read as UTF-8; a provider's raw MIME option keeps
                    // other character sets intact.
                    let bytes = field.bytes().await.map_err(bad_form)?;
                    form.fields
                        .insert(name, String::from_utf8_lossy(&bytes).into_owned());
                }
            }
        }

        Ok(form)
    }
}

/// A form's text fields, and its files with the name of the field each came in.
#[derive(Debug, Default)]
pub(crate) struct Form {
    pub(crate) fields: HashMap<String, String>,
    pub(crate) files: Vec<(String, Attachment)>,
}

impl Form {
    /// The addresses and subject of the header block a provider that parsed the email sends,
    /// falling back to the form's own `from` and `subject` fields.
    pub(crate) fn email(&self, headers: &str) -> InboundEmail {
        let mut email = InboundEmail::from_headers(headers.trim_end());
        if email.from.is_none() {
            email.from = self
                .field("from")
                .and_then(|from| Address::parse_list(from).into_iter().next());
        }
        if email.subject.is_none() {
            email.subject = self.field("subject").map(Into::into);
        }

        email
    }

    /// A field that's present and not empty.
    pub(crate) fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }
}

pub(crate) fn mime(raw: &[u8]) -> laravel::Result<InboundEmail> {
    InboundEmail::from_mime(raw)
        .ok_or_else(|| laravel::abort_with(400, "The email isn't a MIME message."))
}

/// Bytes in lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

fn bad_form(error: multer::Error) -> laravel::Error {
    laravel::abort_with(400, format!("The body isn't a valid form: {error}"))
}

/// The response for a provider whose secret isn't set: its webhook doesn't exist yet.
pub(crate) fn not_configured(driver: &str, variable: &str) -> laravel::Error {
    tracing::warn!("The {driver} mailbox webhook is off until {variable} is set");
    laravel::abort(404)
}

/// The response for a request the provider didn't sign or authorize. Nothing in it is processed.
pub(crate) fn rejected(driver: &str, reason: &str) -> laravel::Error {
    tracing::warn!(driver, reason, "Refused an inbound email webhook");
    laravel::abort(403)
}
