//! Signs payloads the way each provider does, with throwaway keys, for the unit tests and the
//! integration tests. Each signature is computed from the provider's documented scheme, apart from
//! the crate's own code.

#![allow(dead_code)]

use std::io::Write as _;
use std::process::{Command, Stdio};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::time::Timestamp;
use ring::hmac;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

/// TEST ONLY: Mailgun's HTTP webhook signing key.
pub const MAILGUN_KEY: &str = "key-3ax6xnjp29jd6fds4gc373sgvjxteol0";

/// Mailgun's signature: the hex HMAC-SHA256 of the timestamp and the token.
pub fn mailgun_signature(timestamp: &str, token: &str) -> String {
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, MAILGUN_KEY.as_bytes()),
        format!("{timestamp}{token}").as_bytes(),
    );
    hex(tag.as_ref())
}

/// Bytes in lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// TEST ONLY: a Resend webhook's signing secret, in Svix's format.
pub const RESEND_SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";

/// The Svix headers for `body`, signed with [`RESEND_SECRET`] at `timestamp`. The signature
/// header also lists a signature from a rotated secret, as Svix does.
pub fn svix_headers(body: &[u8], timestamp: i64) -> [(&'static str, String); 3] {
    let id = "msg_2Lh9KRb0pzN4LePd3XiA";
    let key = STANDARD.decode(&RESEND_SECRET["whsec_".len()..]).unwrap();
    let signed = [
        id.as_bytes(),
        b".",
        timestamp.to_string().as_bytes(),
        b".",
        body,
    ]
    .concat();
    let signature = STANDARD.encode(hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, &key),
        &signed,
    ));

    [
        ("svix-id", id.to_owned()),
        ("svix-timestamp", timestamp.to_string()),
        (
            "svix-signature",
            format!("v1,bm90IHRoaXMgb25l v1,{signature}"),
        ),
    ]
}

/// TEST ONLY: the secret the Cloudflare Email Worker and the application share.
pub const CLOUDFLARE_SECRET: &str = "test-only-cloudflare-secret";

/// The headers the Email Worker in `cloudflare/worker.js` sends with `body`, delivered from
/// `ada@example.com` to `to` and signed at `timestamp`: its HMAC-SHA256 of the timestamp, the
/// delivery's ID, the percent-encoded envelope and the body's hex SHA-256, one per line.
pub fn cloudflare_headers(body: &[u8], to: &str, timestamp: i64) -> [(&'static str, String); 5] {
    // For letters, digits, `.`, `+` and `@`, the same as the Worker's `encodeURIComponent`.
    let encode = |address: &str| -> String {
        url::form_urlencoded::byte_serialize(address.as_bytes()).collect()
    };
    let fields = [
        timestamp.to_string(),
        "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b".to_owned(),
        encode("ada@example.com"),
        encode(to),
    ];
    let body_sha256 = hex(ring::digest::digest(&ring::digest::SHA256, body).as_ref());
    let signature = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, CLOUDFLARE_SECRET.as_bytes()),
        format!("{}\n{body_sha256}", fields.join("\n")).as_bytes(),
    );
    let [timestamp, id, from, to] = fields;

    [
        ("x-mailbox-timestamp", timestamp),
        ("x-mailbox-id", id),
        ("x-mailbox-from", from),
        ("x-mailbox-to", to),
        ("x-mailbox-signature", hex(signature.as_ref())),
    ]
}

/// The DER of a P-256 public key's `SubjectPublicKeyInfo` before its point.
const P256_SPKI_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// A throwaway SendGrid security policy key, and its public key in base64, as the policy shows it.
pub fn sendgrid_key() -> (EcdsaKeyPair, String) {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let key =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let public = STANDARD.encode([&P256_SPKI_PREFIX[..], key.public_key().as_ref()].concat());

    (key, public)
}

/// SendGrid's signature headers: the ECDSA signature of the timestamp and the body.
pub fn sendgrid_headers(
    key: &EcdsaKeyPair,
    timestamp: &str,
    body: &[u8],
) -> [(&'static str, String); 2] {
    let signature = key
        .sign(&SystemRandom::new(), &[timestamp.as_bytes(), body].concat())
        .unwrap();

    [
        (
            "x-twilio-email-event-webhook-signature",
            STANDARD.encode(signature),
        ),
        (
            "x-twilio-email-event-webhook-timestamp",
            timestamp.to_owned(),
        ),
    ]
}

pub const SNS_CERT_URL: &str =
    "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-0000000000000000000000.pem";
/// TEST ONLY: the throwaway certificate that stands in for SNS's.
pub const SNS_CERT: &str = include_str!("../fixtures/test-only-sns-cert.pem");
const SNS_KEY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/test-only-sns-key.pem"
);
pub const SNS_TOPIC: &str = "arn:aws:sns:us-east-1:123456789012:inbound";
/// When SNS sent the test messages.
const SNS_TIMESTAMP: &str = "2026-12-08T12:00:00.000Z";

/// `seconds` after SNS sent the test messages.
pub fn sns_sent_at(seconds: i64) -> Timestamp {
    let sent_at: Timestamp = SNS_TIMESTAMP.parse().unwrap();
    Timestamp::from_second(sent_at.as_second() + seconds).unwrap()
}

/// An SNS notification of `message`, unsigned.
pub fn sns_notification(message: &str) -> Value {
    json!({
        "Type": "Notification",
        "MessageId": "95df01b4-ee98-5cb9-9903-4c221d41eb5e",
        "TopicArn": SNS_TOPIC,
        "Subject": "Amazon SES Email Receipt Notification",
        "Message": message,
        "Timestamp": SNS_TIMESTAMP,
        "UnsubscribeURL": "https://sns.us-east-1.amazonaws.com/?Action=Unsubscribe&SubscriptionArn=arn",
    })
}

/// An SNS subscription confirmation, unsigned.
pub fn sns_subscription_confirmation() -> Value {
    json!({
        "Type": "SubscriptionConfirmation",
        "MessageId": "165545c9-2a5c-472c-8df2-7ff2be2b3b1b",
        "Token": "test-subscription-token",
        "TopicArn": SNS_TOPIC,
        "Message": "You have chosen to subscribe to the topic arn:aws:sns:us-east-1:123456789012:inbound.\nTo confirm the subscription, visit the SubscribeURL included in this message.",
        "SubscribeURL": "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-east-1:123456789012:inbound&Token=test-subscription-token",
        "Timestamp": SNS_TIMESTAMP,
    })
}

/// Signs an SNS message as SNS does, with the test key, and adds the signature fields. The
/// signature covers each field the message type lists, as `name\nvalue\n`, in name order.
pub fn sns_sign(mut message: Value, version: &str) -> Value {
    let names: &[&str] = if message["Type"] == "Notification" {
        &[
            "Message",
            "MessageId",
            "Subject",
            "Timestamp",
            "TopicArn",
            "Type",
        ]
    } else {
        &[
            "Message",
            "MessageId",
            "SubscribeURL",
            "Timestamp",
            "Token",
            "TopicArn",
            "Type",
        ]
    };
    let signed: String = names
        .iter()
        .filter_map(|name| Some(format!("{name}\n{}\n", message[*name].as_str()?)))
        .collect();

    // ring signs with SHA-256 but not SHA-1, so the signature comes from OpenSSL.
    let digest = if version == "1" { "-sha1" } else { "-sha256" };
    let mut openssl = Command::new("openssl")
        .args(["dgst", digest, "-sign", SNS_KEY])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("openssl signs the test message");
    openssl
        .stdin
        .take()
        .unwrap()
        .write_all(signed.as_bytes())
        .unwrap();
    let signature = openssl.wait_with_output().unwrap().stdout;

    message["SignatureVersion"] = json!(version);
    message["Signature"] = json!(STANDARD.encode(signature));
    message["SigningCertURL"] = json!(SNS_CERT_URL);

    message
}
