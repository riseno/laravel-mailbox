use std::borrow::Cow;

use mail_parser::{AddressList, HeaderForm, MessageParser, PartFlags};
use serde::{Deserialize, Serialize};

/// The longest address list the crate parses, the same as mail-parser's limit on a header block,
/// which it doesn't apply to a list parsed on its own.
const MAX_ADDRESS_LIST: usize = 1 << 20;

/// Whether an address list is past [`MAX_ADDRESS_LIST`], logging that it's left out.
pub(crate) fn oversized_address_list(list: &str) -> bool {
    let oversized = list.len() > MAX_ADDRESS_LIST;
    if oversized {
        tracing::warn!("Skipped an inbound email's address list over the size limit");
    }

    oversized
}

/// An email address, with the display name the message gave it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    /// Parses a header's address list, such as `Ada Lovelace <ada@example.com>, bob@example.com`.
    /// A list over 1 MiB gives no addresses, and a warning is logged.
    pub fn parse_list(header: &str) -> Vec<Self> {
        if oversized_address_list(header) {
            return Vec::new();
        }
        let raw = format!(" {header}\r\n");
        let parsed = HeaderForm::Addresses.parse(raw.as_bytes());
        addresses(parsed.value().as_address())
    }
}

/// A file attached to the email, or an inline part such as an image the HTML shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// The file name the sender gave it.
    pub name: Option<String>,
    pub content_type: String,
    /// The `Content-ID` that the HTML refers to as `cid:..`, without its angle brackets.
    pub content_id: Option<String>,
    #[serde(with = "base64_bytes")]
    pub content: Vec<u8>,
}

/// An email received from a provider, parsed the same way whichever provider sent it.
///
/// [`from_mime`](Self::from_mime) parses a raw message, which most providers can send. A
/// provider that sends only the parts it parsed fills in the same fields, and leaves `raw` empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundEmail {
    /// The `Message-ID` header, without its angle brackets.
    pub message_id: Option<String>,
    /// The first ID in the `In-Reply-To` header, without its angle brackets.
    pub in_reply_to: Option<String>,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// The envelope's recipients, which the provider reports, such as a `Bcc` address that the
    /// headers leave out.
    pub recipients: Vec<String>,
    pub subject: Option<String>,
    /// The plain text body.
    pub text: Option<String>,
    /// The HTML body.
    pub html: Option<String>,
    /// Every header, in the message's order, unfolded.
    pub headers: Vec<(String, String)>,
    pub attachments: Vec<Attachment>,
    /// The message as the provider received it, when the provider sends it.
    #[serde(with = "base64_bytes::option")]
    pub raw: Option<Vec<u8>>,
    /// The spam, virus and authentication verdicts from Amazon SES's signed notification, or the
    /// SPF, DKIM and DMARC results that Cloudflare Email Routing prepends to a message, in its
    /// first `Authentication-Results` field. Other providers give none, and none are read from a
    /// header that a sender can write.
    pub verdicts: Option<Verdicts>,
    /// The ID Amazon SES gave the email, `mail.messageId` in its signed notification. Every SES
    /// email has one, even one without a `Message-ID`, and it stays the same when the
    /// notification is posted again, so it's the key to skip an email already handled. Only the
    /// `ses` driver sets it.
    pub ses_message_id: Option<String>,
    /// The mailbox that code fetched this email from, such as `sam@icloud.com`. Only code sets
    /// it, with [`with_fetched_from`](Self::with_fetched_from), and it is never read from the
    /// message, so a sender can't write it. Webhook mail leaves it `None`.
    pub fetched_from: Option<String>,
    /// The ID that the Cloudflare Email Worker gave this delivery, a UUID it signs with the email.
    /// A post sent again has the same ID, so it's a key to skip an email already handled when it
    /// has no `Message-ID`. A sending server that retries after a temporary failure makes a new
    /// delivery, with a new ID. Only the `cloudflare` driver sets it.
    pub cloudflare_delivery_id: Option<String>,
}

/// The checks Amazon SES ran on a received email, from its receipt, or the SPF, DKIM and DMARC
/// checks Cloudflare Email Routing ran.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdicts {
    pub spam: Option<Verdict>,
    pub virus: Option<Verdict>,
    pub spf: Option<Verdict>,
    pub dkim: Option<Verdict>,
    pub dmarc: Option<Verdict>,
    /// What the sender's domain asks for mail that fails DMARC. SES gives it only then, and
    /// Cloudflare never does.
    pub dmarc_policy: Option<DmarcPolicy>,
}

/// One of SES's verdicts, named as SES sends them, such as `PROCESSING_FAILED`. The `cloudflare`
/// driver reads `pass` as `Pass`, `fail` and `policy` as `Fail`, `softfail`, `neutral` and `none`
/// as `Gray`, and `temperror` and `permerror` as `ProcessingFailed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum Verdict {
    Pass,
    Fail,
    /// SES couldn't tell, such as SPF's `softfail` or a domain without DMARC.
    Gray,
    ProcessingFailed,
    /// The receipt rule doesn't scan for spam and viruses.
    Disabled,
}

/// A domain's DMARC policy, `p=` in its DMARC record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DmarcPolicy {
    None,
    Quarantine,
    Reject,
}

impl InboundEmail {
    /// Parses a raw MIME message. Returns `None` for bytes that aren't one.
    ///
    /// Header fields past mail-parser's limits (65,536 fields in the message, 1 MiB in one header
    /// block) are skipped and a warning is logged. [`raw`](Self::raw) still has them.
    pub fn from_mime(raw: impl Into<Vec<u8>>) -> Option<Self> {
        let raw = raw.into();
        let mut email = Self::parse(&raw)?;
        email.raw = Some(raw);

        Some(email)
    }

    /// The headers and addresses of a header block, such as the one a provider that parses the
    /// message sends next to the bodies.
    pub(crate) fn from_headers(block: &str) -> Self {
        let mut email = Self::parse(format!("{block}\r\n\r\n").as_bytes()).unwrap_or_default();
        email.text = None;

        email
    }

    fn parse(raw: &[u8]) -> Option<Self> {
        let message = MessageParser::new().parse(raw)?;
        // Kept, as other malformed mail is: refusing it would lose the email at a provider that
        // doesn't retry.
        if message
            .parts()
            .any(|part| part.flags().contains(PartFlags::HEADER_LIMIT))
        {
            tracing::warn!("Skipped an inbound email's headers past the parser's limits");
        }
        // mail-parser converts HTML to text, and text to HTML, for a message that lacks one.
        let text = message
            .text_body()
            .find(|part| !part.is_content_type("text", "html"))
            .and_then(|part| part.text());
        let html = message
            .html_body()
            .find(|part| part.is_content_type("text", "html"))
            .and_then(|part| part.text());

        Some(Self {
            message_id: message.message_id().map(Into::into),
            in_reply_to: message
                .in_reply_to()
                .and_then(|ids| ids.first().map(Into::into)),
            from: addresses(message.from()).into_iter().next(),
            to: addresses(message.to()),
            cc: addresses(message.cc()),
            recipients: Vec::new(),
            subject: message.subject().map(Into::into),
            text: text.map(Cow::into_owned),
            html: html.map(Cow::into_owned),
            headers: message
                .headers()
                .iter()
                .map(|header| {
                    let value = match header.value().as_text() {
                        Some(text) => unfold(text),
                        None => unfold(&String::from_utf8_lossy(header.raw_value())),
                    };
                    (header.raw_name().to_owned(), value)
                })
                .collect(),
            attachments: message
                .attachments()
                .map(|part| Attachment {
                    name: part.attachment_name().map(Into::into),
                    content_type: part.content_type().map_or_else(
                        || "application/octet-stream".to_owned(),
                        |kind| match kind.subtype() {
                            Some(subtype) => format!("{}/{subtype}", kind.ctype()),
                            None => kind.ctype().to_owned(),
                        },
                    ),
                    content_id: part.content_id().map(Into::into),
                    content: part.decoded().into_owned(),
                })
                .collect(),
            raw: None,
            verdicts: None,
            ses_message_id: None,
            fetched_from: None,
            cloudflare_delivery_id: None,
        })
    }

    /// The value of the first header with this name, whatever its case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Sets the mailbox that this email was fetched from.
    pub fn with_fetched_from(mut self, mailbox: impl Into<String>) -> Self {
        self.fetched_from = Some(mailbox.into());
        self
    }

    /// The mailbox that this email was fetched from, or `None` for webhook mail.
    pub fn fetched_from(&self) -> Option<&str> {
        self.fetched_from.as_deref()
    }

    /// Whether SES's spam scan passed the email. It's `false` when SES found spam, couldn't
    /// tell or didn't scan, and when the provider gives no [`verdicts`](Self::verdicts).
    /// Cloudflare doesn't scan, so it's always `false` for the `cloudflare` driver.
    pub fn passes_spam_check(&self) -> bool {
        self.passes(|verdicts| verdicts.spam)
    }

    /// Whether SES's virus scan passed the email, as [`passes_spam_check`](Self::passes_spam_check).
    pub fn passes_virus_check(&self) -> bool {
        self.passes(|verdicts| verdicts.virus)
    }

    /// Whether the email passed SES's or Cloudflare's SPF check.
    pub fn passes_spf_check(&self) -> bool {
        self.passes(|verdicts| verdicts.spf)
    }

    /// Whether the email passed SES's or Cloudflare's DKIM check. For Cloudflare, one of the
    /// email's signatures verified, whatever its domain; DMARC checks that it's the sender's.
    pub fn passes_dkim_check(&self) -> bool {
        self.passes(|verdicts| verdicts.dkim)
    }

    /// Whether the email passed SES's or Cloudflare's DMARC check. It's `false` for a domain
    /// without DMARC, which SES calls `GRAY`.
    pub fn passes_dmarc_check(&self) -> bool {
        self.passes(|verdicts| verdicts.dmarc)
    }

    fn passes(&self, verdict: impl FnOnce(&Verdicts) -> Option<Verdict>) -> bool {
        self.verdicts.as_ref().and_then(verdict) == Some(Verdict::Pass)
    }
}

fn addresses(list: Option<AddressList<'_>>) -> Vec<Address> {
    list.into_iter()
        .flat_map(|list| list.mailboxes().collect::<Vec<_>>())
        .filter_map(|mailbox| {
            Some(Address {
                name: mailbox.name().map(Into::into),
                email: mailbox.address()?.to_owned(),
            })
        })
        .collect()
}

fn unfold(value: &str) -> String {
    value
        .replace("\r\n", "")
        .replace('\n', "")
        .trim()
        .to_owned()
}

/// A message ID without its angle brackets, the first of several.
pub(crate) fn message_id(value: &str) -> Option<String> {
    let id = value.split_whitespace().next()?;

    Some(id.trim_start_matches('<').trim_end_matches('>').to_owned())
}

/// Bytes as base64 in a queued job's JSON, rather than a list of numbers.
mod base64_bytes {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(deserializer)?)
            .map_err(de::Error::custom)
    }

    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(
            bytes: &Option<Vec<u8>>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match bytes {
                Some(bytes) => super::serialize(bytes, serializer),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Vec<u8>>, D::Error> {
            Option::<String>::deserialize(deserializer)?
                .map(|text| STANDARD.decode(text).map_err(de::Error::custom))
                .transpose()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMAIL: &str = include_str!("../tests/fixtures/email.eml");

    #[test]
    fn a_mime_message_is_parsed_with_its_attachments() {
        let email = InboundEmail::from_mime(EMAIL).unwrap();

        assert_eq!(email.message_id.as_deref(), Some("order-1042@shop.example"));
        assert_eq!(email.in_reply_to.as_deref(), Some("question-7@example.com"));
        assert_eq!(
            email.from,
            Some(Address {
                name: Some("Ada Lovelace".into()),
                email: "ada@example.com".into(),
            })
        );
        let to: Vec<_> = email.to.iter().map(|to| to.email.as_str()).collect();
        assert_eq!(to, ["orders@shop.example", "support@shop.example"]);
        assert_eq!(email.cc[0].email, "charles@example.com");
        assert_eq!(email.subject.as_deref(), Some("Order 1042: café receipt"));
        assert_eq!(
            email.text.as_deref(),
            Some("Please find the receipt attached.")
        );
        assert_eq!(
            email.html.as_deref(),
            Some("<p>Please find the receipt attached.</p><img src=\"cid:logo@shop\">")
        );
        assert_eq!(email.header("x-mailer"), Some("Analytical Engine 1.0"));
        assert_eq!(email.header("X-Folded"), Some("one two"));
        assert_eq!(email.raw.as_deref(), Some(EMAIL.as_bytes()));

        let [logo, receipt] = email.attachments.as_slice() else {
            panic!("two attachments: {:?}", email.attachments);
        };
        assert_eq!(receipt.name.as_deref(), Some("receipt.pdf"));
        assert_eq!(receipt.content_type, "application/pdf");
        assert_eq!(receipt.content, b"%PDF-1.4 receipt");
        assert_eq!(logo.content_type, "image/png");
        assert_eq!(logo.content_id.as_deref(), Some("logo@shop"));
        assert_eq!(logo.content, b"\x89PNG");
    }

    #[test]
    fn a_plain_message_has_no_html() {
        let email = InboundEmail::from_mime("Subject: Hi\r\n\r\nJust text\r\n").unwrap();

        assert_eq!(email.text.as_deref(), Some("Just text\r\n"));
        assert_eq!(email.html, None);
        assert!(email.attachments.is_empty());
    }

    #[test]
    fn a_flood_of_headers_is_cut_at_the_parsers_limit() {
        let raw = format!("Subject: Hi\r\n{}\r\nbody", "X: y\r\n".repeat(100_000));
        let email = InboundEmail::from_mime(raw).unwrap();

        assert_eq!(email.headers.len(), 65_536);
        assert_eq!(email.subject.as_deref(), Some("Hi"));
        assert_eq!(email.text.as_deref(), Some("body"));
    }

    #[test]
    fn a_header_block_gives_the_addresses_without_a_body() {
        let email = InboundEmail::from_headers(
            "From: Ada <ada@example.com>\r\nTo: orders@shop.example\r\nSubject: Hello",
        );

        assert_eq!(email.from.unwrap().email, "ada@example.com");
        assert_eq!(email.to[0].email, "orders@shop.example");
        assert_eq!(email.subject.as_deref(), Some("Hello"));
        assert_eq!((email.text, email.raw), (None, None));
    }

    #[test]
    fn address_lists_keep_their_names() {
        assert_eq!(
            Address::parse_list("\"Lovelace, Ada\" <ada@example.com>, bob@example.com"),
            [
                Address {
                    name: Some("Lovelace, Ada".into()),
                    email: "ada@example.com".into(),
                },
                Address {
                    name: None,
                    email: "bob@example.com".into(),
                },
            ]
        );
    }

    #[test]
    fn an_oversized_address_list_is_left_out() {
        let list = "a@b,".repeat(35 * 1024 * 1024 / 4);
        assert!(Address::parse_list(&list).is_empty());

        assert_eq!(
            Address::parse_list(&list[..MAX_ADDRESS_LIST]).len(),
            MAX_ADDRESS_LIST / 4
        );
    }

    #[test]
    fn message_ids_lose_their_brackets() {
        assert_eq!(message_id(" <a@b> <c@d>").as_deref(), Some("a@b"));
        assert_eq!(message_id("e@f").as_deref(), Some("e@f"));
        assert_eq!(message_id(""), None);
    }

    #[test]
    fn emails_survive_a_queued_job() {
        let mut email = InboundEmail::from_mime(EMAIL).unwrap();
        email.verdicts = Some(Verdicts {
            spam: Some(Verdict::ProcessingFailed),
            dmarc_policy: Some(DmarcPolicy::Reject),
            ..Verdicts::default()
        });
        let mut json = serde_json::to_value(&email).unwrap();

        assert_eq!(
            json["attachments"][1]["content"],
            "JVBERi0xLjQgcmVjZWlwdA=="
        );
        assert_eq!(json["verdicts"]["spam"], "PROCESSING_FAILED");
        assert_eq!(json["verdicts"]["dmarc_policy"], "reject");
        assert_eq!(
            serde_json::from_value::<InboundEmail>(json.clone()).unwrap(),
            email
        );

        // A job that 0.3.0 queued has no verdicts.
        json.as_object_mut().unwrap().remove("verdicts");
        let queued = serde_json::from_value::<InboundEmail>(json).unwrap();
        assert_eq!(queued.verdicts, None);
    }

    #[test]
    fn fetched_from_is_set_by_code_and_old_jobs_lack_it() {
        let email = InboundEmail::from_mime(EMAIL).unwrap();
        assert_eq!(email.fetched_from(), None);

        let email = email.with_fetched_from("sam@icloud.com");
        assert_eq!(email.fetched_from(), Some("sam@icloud.com"));

        let json = serde_json::to_value(&email).unwrap();
        assert_eq!(json["fetched_from"], "sam@icloud.com");
        assert_eq!(
            serde_json::from_value::<InboundEmail>(json.clone()).unwrap(),
            email
        );

        // A job that 0.3.1 queued has no `fetched_from`.
        let mut json = json;
        json.as_object_mut().unwrap().remove("fetched_from");
        let queued = serde_json::from_value::<InboundEmail>(json).unwrap();
        assert_eq!(queued.fetched_from(), None);
    }

    #[test]
    fn only_a_pass_passes_a_check() {
        let mut email = InboundEmail::default();
        assert!(!email.passes_spam_check() && !email.passes_dmarc_check());

        email.verdicts = Some(Verdicts {
            spam: Some(Verdict::Pass),
            virus: Some(Verdict::Pass),
            spf: Some(Verdict::Gray),
            dkim: Some(Verdict::Fail),
            dmarc: None,
            dmarc_policy: None,
        });
        assert!(email.passes_spam_check() && email.passes_virus_check());
        assert!(!email.passes_spf_check() && !email.passes_dkim_check());
        assert!(!email.passes_dmarc_check());
    }
}
