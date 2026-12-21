use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::http::client;
use laravel::time::Timestamp;
use regex::Regex;
use ring::signature::{RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY, UnparsedPublicKey};
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{
    AlgorithmIdentifier, CertificateDer, InvalidSignature, SignatureVerificationAlgorithm, alg_id,
};
use serde::Deserialize;
use url::Url;
use webpki::EndEntityCert;

use crate::http::webhook::rejected;

/// The hosts that serve SNS's signing certificates and subscription URLs, as AWS's own message
/// validators accept them.
static SNS_HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^sns\.[a-zA-Z0-9\-]{3,}\.amazonaws\.com(\.cn)?$").expect("the host regex")
});

/// An Amazon SNS message, as SNS posts it to an HTTPS subscription.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Message {
    #[serde(rename = "Type")]
    pub(crate) kind: String,
    pub(crate) message_id: String,
    pub(crate) token: Option<String>,
    pub(crate) topic_arn: String,
    pub(crate) subject: Option<String>,
    pub(crate) message: String,
    pub(crate) timestamp: String,
    pub(crate) signature_version: String,
    pub(crate) signature: String,
    #[serde(rename = "SigningCertURL")]
    pub(crate) signing_cert_url: String,
    #[serde(rename = "SubscribeURL")]
    pub(crate) subscribe_url: Option<String>,
}

impl Message {
    /// Checks the signature against the certificate SNS signed it with. A message whose
    /// certificate isn't on an SNS host, or whose signature doesn't match, is refused.
    pub(crate) async fn verify(&self) -> laravel::Result<()> {
        let algorithm: &dyn SignatureVerificationAlgorithm = match self.signature_version.as_str() {
            "1" => &RsaPkcs1Sha1,
            "2" => webpki::ring::RSA_PKCS1_2048_8192_SHA256,
            _ => return Err(rejected("ses", "the signature version isn't 1 or 2")),
        };
        let cert_url = sns_url(&self.signing_cert_url)
            .filter(|url| url.path().ends_with(".pem"))
            .ok_or_else(|| rejected("ses", "the signing certificate isn't on an SNS host"))?;
        let signed = self
            .string_to_sign()
            .ok_or_else(|| rejected("ses", "the message lacks a field its signature covers"))?;
        let signature = STANDARD
            .decode(&self.signature)
            .map_err(|_| rejected("ses", "the signature isn't base64"))?;

        // ponytail: fetches the certificate for each message; cache it by URL if volume grows.
        let pem = client::get(cert_url.as_str()).ensure_successful().await?;
        let der = CertificateDer::from_pem_slice(pem.bytes())
            .map_err(|_| rejected("ses", "the signing certificate isn't PEM"))?;
        let certificate = EndEntityCert::try_from(&der)
            .map_err(|_| rejected("ses", "the signing certificate doesn't parse"))?;

        certificate
            .verify_signature(algorithm, signed.as_bytes(), &signature)
            .map_err(|_| rejected("ses", "the signature doesn't match"))
    }

    /// Refuses a message that SNS sent more than `tolerance` seconds from `now`, such as a
    /// notification someone kept and posts again.
    pub(crate) fn check_timestamp(&self, now: Timestamp, tolerance: u64) -> laravel::Result<()> {
        let sent_at: Timestamp = self
            .timestamp
            .parse()
            .map_err(|_| rejected("ses", "the timestamp isn't a date"))?;
        if (now.as_second() - sent_at.as_second()).unsigned_abs() > tolerance {
            return Err(rejected(
                "ses",
                "the message was sent more than MAILBOX_SES_TOLERANCE seconds from now",
            ));
        }

        Ok(())
    }

    /// The `name\nvalue\n` lines that the signature covers, by message type.
    fn string_to_sign(&self) -> Option<String> {
        let fields: Vec<(&str, Option<&str>)> = match self.kind.as_str() {
            "Notification" => vec![
                ("Message", Some(&self.message)),
                ("MessageId", Some(&self.message_id)),
                ("Subject", self.subject.as_deref()),
                ("Timestamp", Some(&self.timestamp)),
                ("TopicArn", Some(&self.topic_arn)),
                ("Type", Some(&self.kind)),
            ],
            "SubscriptionConfirmation" | "UnsubscribeConfirmation" => vec![
                ("Message", Some(&self.message)),
                ("MessageId", Some(&self.message_id)),
                ("SubscribeURL", Some(self.subscribe_url.as_deref()?)),
                ("Timestamp", Some(&self.timestamp)),
                ("Token", Some(self.token.as_deref()?)),
                ("TopicArn", Some(&self.topic_arn)),
                ("Type", Some(&self.kind)),
            ],
            _ => return None,
        };

        Some(
            fields
                .into_iter()
                .filter_map(|(name, value)| Some(format!("{name}\n{}\n", value?)))
                .collect(),
        )
    }

    /// Confirms the subscription by visiting its `SubscribeURL`, once the message is verified.
    pub(crate) async fn confirm(&self) -> laravel::Result<()> {
        let url = self
            .subscribe_url
            .as_deref()
            .and_then(sns_url)
            .ok_or_else(|| rejected("ses", "the subscribe URL isn't on an SNS host"))?;
        client::get(url.as_str()).ensure_successful().await?;
        tracing::info!(topic = self.topic_arn, "Confirmed the SNS subscription");

        Ok(())
    }
}

/// An HTTPS URL on an SNS host.
fn sns_url(url: &str) -> Option<Url> {
    Url::parse(url).ok().filter(|url| {
        url.scheme() == "https" && url.host_str().is_some_and(|host| SNS_HOST.is_match(host))
    })
}

/// `SHA1withRSA`, which messages with `SignatureVersion` 1 are signed with. webpki has no SHA-1, so
/// it comes from ring.
#[derive(Debug)]
struct RsaPkcs1Sha1;

impl SignatureVerificationAlgorithm for RsaPkcs1Sha1 {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY, public_key)
            .verify(message, signature)
            .map_err(|_| InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::RSA_ENCRYPTION
    }

    /// `sha1WithRSAEncryption`. webpki only compares it when it checks a certificate chain,
    /// which an SNS message doesn't have.
    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        AlgorithmIdentifier::from_slice(&[
            0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05, 0x00,
        ])
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::common::{
        SNS_CERT, SNS_CERT_URL, sns_notification, sns_sent_at, sns_sign,
        sns_subscription_confirmation,
    };

    fn unsigned(mut message: serde_json::Value) -> Message {
        message["SignatureVersion"] = json!("1");
        message["Signature"] = json!("");
        message["SigningCertURL"] = json!(SNS_CERT_URL);
        serde_json::from_value(message).unwrap()
    }

    #[test]
    fn the_signed_string_lists_the_fields_by_type() {
        assert_eq!(
            unsigned(sns_notification("hello"))
                .string_to_sign()
                .unwrap(),
            "Message\nhello\nMessageId\n95df01b4-ee98-5cb9-9903-4c221d41eb5e\nSubject\nAmazon SES Email Receipt Notification\nTimestamp\n2026-12-08T12:00:00.000Z\nTopicArn\narn:aws:sns:us-east-1:123456789012:inbound\nType\nNotification\n"
        );

        let mut without_subject = sns_notification("hello");
        without_subject.as_object_mut().unwrap().remove("Subject");
        assert!(
            !unsigned(without_subject)
                .string_to_sign()
                .unwrap()
                .contains("Subject")
        );

        let confirmation = sns_subscription_confirmation();
        let field = |name: &str| confirmation[name].as_str().unwrap().to_owned();
        assert_eq!(
            unsigned(confirmation.clone()).string_to_sign().unwrap(),
            format!(
                "Message\n{}\nMessageId\n{}\nSubscribeURL\n{}\nTimestamp\n{}\nToken\n{}\nTopicArn\n{}\nType\nSubscriptionConfirmation\n",
                field("Message"),
                field("MessageId"),
                field("SubscribeURL"),
                field("Timestamp"),
                field("Token"),
                field("TopicArn"),
            )
        );

        let mut without_token = sns_subscription_confirmation();
        without_token.as_object_mut().unwrap().remove("Token");
        assert_eq!(unsigned(without_token).string_to_sign(), None);
    }

    #[test]
    fn a_message_sent_outside_the_tolerance_is_refused() {
        let message = unsigned(sns_notification("hello"));

        for seconds in [0, 3600, -3600] {
            message.check_timestamp(sns_sent_at(seconds), 3600).unwrap();
        }
        for seconds in [3601, -3601] {
            assert_eq!(
                message
                    .check_timestamp(sns_sent_at(seconds), 3600)
                    .unwrap_err()
                    .status(),
                403
            );
        }

        let mut undated = sns_notification("hello");
        undated["Timestamp"] = json!("yesterday");
        assert_eq!(
            unsigned(undated)
                .check_timestamp(sns_sent_at(0), 3600)
                .unwrap_err()
                .status(),
            403
        );
    }

    #[test]
    fn only_https_urls_on_sns_hosts_are_trusted() {
        assert!(sns_url(SNS_CERT_URL).is_some());
        assert!(sns_url("https://sns.cn-north-1.amazonaws.com.cn/cert.pem").is_some());
        assert!(sns_url("http://sns.us-east-1.amazonaws.com/cert.pem").is_none());
        assert!(sns_url("https://sns.us-east-1.amazonaws.com.evil.example/cert.pem").is_none());
        assert!(sns_url("https://evil.example/sns.us-east-1.amazonaws.com/cert.pem").is_none());
        assert!(sns_url("https://s3.amazonaws.com/cert.pem").is_none());
    }

    #[test]
    fn both_signature_versions_verify_against_the_certificate() {
        let der = CertificateDer::from_pem_slice(SNS_CERT.as_bytes()).unwrap();
        let certificate = EndEntityCert::try_from(&der).unwrap();

        for (version, algorithm) in [
            ("1", &RsaPkcs1Sha1 as &dyn SignatureVerificationAlgorithm),
            ("2", webpki::ring::RSA_PKCS1_2048_8192_SHA256),
        ] {
            let message: Message =
                serde_json::from_value(sns_sign(sns_notification("hello"), version)).unwrap();
            let signature = STANDARD.decode(&message.signature).unwrap();
            let signed = message.string_to_sign().unwrap();

            certificate
                .verify_signature(algorithm, signed.as_bytes(), &signature)
                .unwrap();
            let tampered = signed.replace("hello", "hullo");
            assert!(
                certificate
                    .verify_signature(algorithm, tampered.as_bytes(), &signature)
                    .is_err()
            );
        }
    }
}
