//! Each provider's webhook, end to end through Laravel's test client: the signature or the
//! credentials are checked, the email is parsed, and the mailbox routes it. The providers' APIs
//! and SNS's certificate are faked with `client::fake()`.

mod common;

use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;
use laravel::http::middleware::PreventRequestForgery;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel_mailbox::{InboundEmail, Mailbox, MailboxServiceProvider, Params, Verdict, Verdicts};
use serde_json::{Value, json};

use common::*;

const EMAIL: &str = include_str!("fixtures/email.eml");
const POSTMARK: &str = include_str!("fixtures/postmark.json");
const NOW: i64 = 1_800_000_000;
/// When the test Mailgun and SendGrid posts were signed.
const SIGNED_AT: &str = "1770920772";

/// `seconds` after the test Mailgun and SendGrid posts were signed.
fn signed_at(seconds: i64) -> Timestamp {
    Timestamp::from_second(SIGNED_AT.parse::<i64>().unwrap() + seconds).unwrap()
}

/// The emails the mailbox's handlers received, with the route and the parameter each took.
#[derive(Default)]
struct Inbox(Mutex<Vec<(&'static str, String, InboundEmail)>>);

fn mailboxes(mailbox: &mut Mailbox) {
    mailbox.to(
        "{user}@shop.example",
        async |email: InboundEmail, Params(user): Params<String>, inbox: Inject<Inbox>| {
            inbox.0.lock().unwrap().push(("shop", user, email));
        },
    );
    mailbox.fallback(async |email: InboundEmail, inbox: Inject<Inbox>| {
        inbox
            .0
            .lock()
            .unwrap()
            .push(("fallback", String::new(), email));
    });
}

fn configure(envs: &[(&str, &str)]) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(envs.iter().copied())
        .with_providers(|providers| {
            providers.add(MailboxServiceProvider::new(mailboxes));
        })
        .with_services(|app| {
            app.instance(Inbox::default());
        })
}

/// Runs `test` in the scope of an application configured with `envs`, so the fakes reach it.
async fn with_app(envs: &[(&str, &str)], test: impl AsyncFnOnce(&Application)) {
    let app = configure(envs).create();
    app.scope(async || test(&app).await).await;
}

/// The emails received since the last call.
async fn inbox(app: &Application) -> Vec<(&'static str, String, InboundEmail)> {
    std::mem::take(&mut *app.resolve::<Inbox>().await.0.lock().unwrap())
}

/// Asserts that the fixture email arrived once, through the `shop` route.
async fn assert_received_fixture(app: &Application) -> InboundEmail {
    let mut received = inbox(app).await;
    assert_eq!(received.len(), 1, "{received:?}");
    let (route, user, email) = received.remove(0);
    assert_eq!((route, user.as_str()), ("shop", "orders"));
    assert_eq!(email.message_id.as_deref(), Some("order-1042@shop.example"));
    assert_eq!(email.attachments.len(), 2);

    email
}

/// A `multipart/form-data` body, with SendGrid's boundary.
fn multipart(fields: &[(&str, &str)], files: &[(&str, &str, &str, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "xYzZY";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .bytes(),
        );
    }
    for (name, file_name, content_type, content) in files {
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .bytes(),
        );
        body.extend_from_slice(content);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").bytes());

    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn mailgun_fields(token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("timestamp", SIGNED_AT.to_owned()),
        ("token", token.to_owned()),
        ("signature", mailgun_signature(SIGNED_AT, token)),
        ("recipient", "orders@shop.example".to_owned()),
        ("sender", "ada@example.com".to_owned()),
        ("subject", "Order 1042: café receipt".to_owned()),
    ]
}

#[laravel::test]
async fn mailgun_forwards_a_signed_raw_message() {
    with_app(
        &[("MAILBOX_MAILGUN_SIGNING_KEY", MAILGUN_KEY)],
        async |app| {
            app.travel_to(signed_at(0));
            let mut fields = mailgun_fields("mailgun-test-token-of-fifty-characters-0000000001");
            fields.push(("body-mime", EMAIL.to_owned()));

            // A post from another site gets no CSRF check.
            app.post("/laravel-mailbox/mailgun/mime")
                .header("sec-fetch-site", "cross-site")
                .form(&fields)
                .await
                .assert_ok()
                .assert_see("OK");

            let email = assert_received_fixture(app).await;
            assert_eq!(email.recipients, ["orders@shop.example"]);
            assert_eq!(email.raw.as_deref(), Some(EMAIL.as_bytes()));
        },
    )
    .await;
}

#[laravel::test]
async fn mailgun_forwards_the_parts_it_parsed_with_their_files() {
    with_app(
        &[("MAILBOX_MAILGUN_SIGNING_KEY", MAILGUN_KEY)],
        async |app| {
            app.travel_to(signed_at(0));
            let headers = json!([
                ["From", "Ada Lovelace <ada@example.com>"],
                ["To", "Orders <orders@shop.example>"],
                ["Subject", "Order 1042: café receipt"],
                ["Message-Id", "<order-1042@shop.example>"],
            ])
            .to_string();
            let mut fields = mailgun_fields("mailgun-test-token-of-fifty-characters-0000000002");
            fields.extend([
                ("body-plain", "Please find the receipt attached.".to_owned()),
                (
                    "body-html",
                    "<p>Please find the receipt attached.</p>".to_owned(),
                ),
                ("attachment-count", "2".to_owned()),
                (
                    "content-id-map",
                    r#"{"<logo@shop>": "attachment-2"}"#.to_owned(),
                ),
                ("message-headers", headers),
            ]);
            let fields: Vec<(&str, &str)> = fields
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            let (content_type, body) = multipart(
                &fields,
                &[
                    (
                        "attachment-1",
                        "receipt.pdf",
                        "application/pdf",
                        b"%PDF-1.4 receipt",
                    ),
                    ("attachment-2", "logo.png", "image/png", b"\x89PNG"),
                ],
            );

            app.post("/laravel-mailbox/mailgun")
                .header("content-type", content_type)
                .body(body)
                .await
                .assert_ok();

            let email = assert_received_fixture(app).await;
            assert_eq!(email.to[0].name.as_deref(), Some("Orders"));
            assert_eq!(
                email.text.as_deref(),
                Some("Please find the receipt attached.")
            );
            assert_eq!(email.attachments[0].name.as_deref(), Some("receipt.pdf"));
            assert_eq!(email.attachments[0].content, b"%PDF-1.4 receipt");
            assert_eq!(email.attachments[1].content_type, "image/png");
            assert_eq!(
                email.attachments[1].content_id.as_deref(),
                Some("logo@shop")
            );
            assert_eq!(email.raw, None);
        },
    )
    .await;
}

#[laravel::test]
async fn mailgun_leaves_out_an_oversized_address_list_and_keeps_the_email() {
    with_app(
        &[("MAILBOX_MAILGUN_SIGNING_KEY", MAILGUN_KEY)],
        async |app| {
            app.travel_to(signed_at(0));
            let list = "a@b,".repeat(35 * 1024 * 1024 / 4);
            let mut fields = mailgun_fields("mailgun-test-token-of-fifty-characters-0000000004");
            fields.extend([
                (
                    "message-headers",
                    json!([["To", "orders@shop.example"]]).to_string(),
                ),
                ("from", list[..2 << 20].to_owned()),
                ("recipient", list),
            ]);
            let fields: Vec<(&str, &str)> = fields
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            let (content_type, body) = multipart(&fields, &[]);

            app.post("/laravel-mailbox/mailgun")
                .header("content-type", content_type)
                .body(body)
                .await
                .assert_ok();

            let inbox = inbox(app).await;
            let email = &inbox[0].2;
            assert_eq!(email.to[0].email, "orders@shop.example");
            assert_eq!(email.from, None);
            assert!(email.recipients.is_empty());
        },
    )
    .await;
}

#[laravel::test]
async fn mailgun_refuses_a_post_signed_with_another_key() {
    with_app(
        &[("MAILBOX_MAILGUN_SIGNING_KEY", "key-another")],
        async |app| {
            let mut fields = mailgun_fields("mailgun-test-token-of-fifty-characters-0000000001");
            fields.push(("body-mime", EMAIL.to_owned()));

            app.post("/laravel-mailbox/mailgun/mime")
                .form(&fields)
                .await
                .assert_status(403);
            assert!(inbox(app).await.is_empty());
        },
    )
    .await;
}

#[laravel::test]
async fn mailgun_refuses_a_post_signed_outside_its_tolerance() {
    let mut fields = mailgun_fields("mailgun-test-token-of-fifty-characters-0000000003");
    fields.push(("body-mime", EMAIL.to_owned()));

    with_app(
        &[("MAILBOX_MAILGUN_SIGNING_KEY", MAILGUN_KEY)],
        async |app| {
            // Mailgun retries a failed post for eight hours, and a day is allowed.
            app.travel_to(signed_at(86400));
            app.post("/laravel-mailbox/mailgun/mime")
                .form(&fields)
                .await
                .assert_ok();
            assert_received_fixture(app).await;

            // Anyone who kept the post could send it again, as often as they like.
            for seconds in [86401, -86401] {
                app.travel_to(signed_at(seconds));
                app.post("/laravel-mailbox/mailgun/mime")
                    .form(&fields)
                    .await
                    .assert_status(403);
            }
            assert!(inbox(app).await.is_empty());
        },
    )
    .await;

    let envs = [
        ("MAILBOX_MAILGUN_SIGNING_KEY", MAILGUN_KEY),
        ("MAILBOX_MAILGUN_TOLERANCE", "60"),
    ];
    with_app(&envs, async |app| {
        app.travel_to(signed_at(61));
        app.post("/laravel-mailbox/mailgun/mime")
            .form(&fields)
            .await
            .assert_status(403);
    })
    .await;
}

#[laravel::test]
async fn a_provider_without_its_secret_has_no_webhook() {
    with_app(&[], async |app| {
        for driver in [
            "mailgun",
            "postmark",
            "sendgrid",
            "ses",
            "resend",
            "cloudflare",
            "local",
            "unknown",
        ] {
            app.post(format!("/laravel-mailbox/{driver}"))
                .body(EMAIL)
                .await
                .assert_status(404);
        }
        assert!(inbox(app).await.is_empty());
    })
    .await;
}

#[laravel::test]
async fn postmark_posts_its_json_with_basic_auth() {
    let envs = [
        ("MAILBOX_HTTP_USERNAME", "postmark"),
        ("MAILBOX_HTTP_PASSWORD", "s3cret"),
    ];
    with_app(&envs, async |app| {
        let mut payload: Value = serde_json::from_str(POSTMARK).unwrap();
        payload["ToFull"][0]["Email"] = json!("orders@shop.example");
        let basic = |credentials: &str| format!("Basic {}", STANDARD.encode(credentials));

        app.post("/laravel-mailbox/postmark")
            .header("authorization", basic("postmark:s3cret"))
            .json(&payload)
            .await
            .assert_ok();

        let received = inbox(app).await;
        assert_eq!(received.len(), 1);
        let (route, user, email) = &received[0];
        assert_eq!((*route, user.as_str()), ("shop", "orders"));
        assert_eq!(email.subject.as_deref(), Some("This is an inbound message"));
        assert_eq!(
            email.recipients,
            ["451d9b70cf9364d23ff6f9d51d870251569e+ahoy@inbound.postmarkapp.com"]
        );
        assert_eq!(email.attachments[0].content, b"\x89PNG");

        app.post("/laravel-mailbox/postmark")
            .header("authorization", basic("postmark:guess"))
            .json(&payload)
            .await
            .assert_status(401)
            .assert_header("www-authenticate", "Basic realm=\"mailbox\"");
        app.post("/laravel-mailbox/postmark")
            .json(&payload)
            .await
            .assert_status(401);
        assert!(inbox(app).await.is_empty());
    })
    .await;
}

#[laravel::test]
async fn postmark_posts_the_raw_message_to_a_url_with_a_token() {
    with_app(&[("MAILBOX_HTTP_TOKEN", "t0ken-in-the-url")], async |app| {
        let mut payload: Value = serde_json::from_str(POSTMARK).unwrap();
        payload["RawEmail"] = json!(EMAIL);

        app.post("/laravel-mailbox/postmark/t0ken-in-the-url")
            .json(&payload)
            .await
            .assert_ok();
        let email = assert_received_fixture(app).await;
        assert_eq!(email.raw.as_deref(), Some(EMAIL.as_bytes()));

        app.post("/laravel-mailbox/postmark/another-token")
            .json(&payload)
            .await
            .assert_status(403);
        app.post("/laravel-mailbox/postmark")
            .json(&payload)
            .await
            .assert_status(403);
        assert!(inbox(app).await.is_empty());
    })
    .await;
}

#[laravel::test]
async fn sendgrid_posts_a_signed_raw_message() {
    let (key, public) = sendgrid_key();
    with_app(
        &[("MAILBOX_SENDGRID_VERIFICATION_KEY", &public)],
        async |app| {
            app.travel_to(signed_at(0));
            let (content_type, body) = multipart(
                &[
                    ("email", EMAIL),
                    (
                        "envelope",
                        r#"{"to":["orders@shop.example"],"from":"ada@example.com"}"#,
                    ),
                    (
                        "charsets",
                        r#"{"to":"UTF-8","subject":"UTF-8","from":"UTF-8"}"#,
                    ),
                    ("SPF", "pass"),
                ],
                &[],
            );
            let post = async |headers: [(&'static str, String); 2], body: Vec<u8>| {
                let mut request = app
                    .post("/laravel-mailbox/sendgrid")
                    .header("content-type", &content_type);
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                request.body(body).await
            };

            post(sendgrid_headers(&key, SIGNED_AT, &body), body.clone())
                .await
                .assert_ok();
            let email = assert_received_fixture(app).await;
            assert_eq!(email.recipients, ["orders@shop.example"]);

            let mut tampered = body.clone();
            tampered.extend(b"\r\n");
            post(sendgrid_headers(&key, SIGNED_AT, &body), tampered)
                .await
                .assert_status(403);
            let (another, _) = sendgrid_key();
            post(sendgrid_headers(&another, SIGNED_AT, &body), body)
                .await
                .assert_status(403);
            assert!(inbox(app).await.is_empty());
        },
    )
    .await;
}

#[laravel::test]
async fn sendgrid_refuses_a_post_signed_outside_its_tolerance() {
    let (key, public) = sendgrid_key();
    let (content_type, body) = multipart(&[("email", EMAIL)], &[]);
    let headers = sendgrid_headers(&key, SIGNED_AT, &body);
    let post = async |app: &Application| {
        let mut request = app
            .post("/laravel-mailbox/sendgrid")
            .header("content-type", &content_type);
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        request.body(body.clone()).await
    };

    with_app(
        &[("MAILBOX_SENDGRID_VERIFICATION_KEY", &public)],
        async |app| {
            // SendGrid retries a failed post for three days, and three days are allowed.
            app.travel_to(signed_at(259200));
            post(app).await.assert_ok();
            assert_received_fixture(app).await;

            // Anyone who kept the post could send it again, as often as they like.
            for seconds in [259201, -259201] {
                app.travel_to(signed_at(seconds));
                post(app).await.assert_status(403);
            }
            assert!(inbox(app).await.is_empty());
        },
    )
    .await;

    let envs = [
        ("MAILBOX_SENDGRID_VERIFICATION_KEY", public.as_str()),
        ("MAILBOX_SENDGRID_TOLERANCE", "60"),
    ];
    with_app(&envs, async |app| {
        app.travel_to(signed_at(61));
        post(app).await.assert_status(403);
    })
    .await;
}

#[laravel::test]
async fn sendgrid_posts_the_parts_it_parsed_to_a_url_with_a_token() {
    with_app(&[("MAILBOX_HTTP_TOKEN", "t0ken")], async |app| {
        let (content_type, body) = multipart(
            &[
                (
                    "headers",
                    "From: Ada <ada@example.com>\nTo: support@example.org\nSubject: Hello\n",
                ),
                ("text", "Hi there"),
                ("attachments", "1"),
                (
                    "attachment-info",
                    r#"{"attachment1": {"filename": "notes.txt", "type": "text/plain"}}"#,
                ),
                (
                    "envelope",
                    r#"{"to":["hidden@shop.example"],"from":"ada@example.com"}"#,
                ),
            ],
            &[("attachment1", "notes.txt", "text/plain", b"notes")],
        );

        app.post("/laravel-mailbox/sendgrid/t0ken")
            .header("content-type", &content_type)
            .body(body.clone())
            .await
            .assert_ok();
        let received = inbox(app).await;
        let (route, user, email) = &received[0];
        // The envelope's recipient matches the route, though the `To` header doesn't.
        assert_eq!((*route, user.as_str()), ("shop", "hidden"));
        assert_eq!(email.text.as_deref(), Some("Hi there"));
        assert_eq!(email.attachments[0].content, b"notes");

        app.post("/laravel-mailbox/sendgrid")
            .header("content-type", &content_type)
            .body(body)
            .await
            .assert_status(403);
    })
    .await;
}

/// SES's `Received` notification for an SNS action, with the message in base64.
fn ses_notification(content: &str) -> String {
    json!({
        "notificationType": "Received",
        "mail": {
            "timestamp": "2026-12-08T12:00:00.000Z",
            "source": "ada@example.com",
            "messageId": "o3vrnil0e2ic28trm7dfhrc2v0clambda4nbp0g1",
            "destination": ["orders@shop.example"],
        },
        "receipt": {
            "recipients": ["orders@shop.example"],
            "spamVerdict": { "status": "PASS" },
            "virusVerdict": { "status": "PASS" },
            "action": { "type": "SNS", "topicArn": SNS_TOPIC, "encoding": "BASE64" },
        },
        "content": STANDARD.encode(content),
    })
    .to_string()
}

/// Fakes SNS's certificate and subscription URL, and moves the clock to when SNS sent the test
/// messages.
fn fake_sns(app: &Application) -> client::HttpFake {
    app.travel_to(sns_sent_at(0));
    client::fake()
        .with(
            "sns.us-east-1.amazonaws.com/SimpleNotificationService-*",
            SNS_CERT,
        )
        .with(
            "sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription*",
            200,
        )
        .prevent_stray_requests()
}

async fn post_sns(app: &Application, message: &Value) -> TestResponse {
    app.post("/laravel-mailbox/ses")
        .header("content-type", "text/plain; charset=UTF-8")
        .header(
            "x-amz-sns-message-type",
            message["Type"].as_str().unwrap_or_default(),
        )
        .body(message.to_string())
        .await
}

#[laravel::test]
async fn ses_notifications_signed_with_either_version_carry_the_message() {
    with_app(&[("MAILBOX_SES_TOPIC_ARN", SNS_TOPIC)], async |app| {
        let http = fake_sns(app);

        for version in ["1", "2"] {
            let message = sns_sign(sns_notification(&ses_notification(EMAIL)), version);
            post_sns(app, &message).await.assert_ok();

            let email = assert_received_fixture(app).await;
            assert_eq!(email.recipients, ["orders@shop.example"]);
            assert_eq!(email.raw.as_deref(), Some(EMAIL.as_bytes()));
        }
        http.assert_sent(|request| request.url() == SNS_CERT_URL);
    })
    .await;
}

#[laravel::test]
async fn ses_refuses_messages_it_cannot_verify() {
    with_app(&[("MAILBOX_SES_TOPIC_ARN", SNS_TOPIC)], async |app| {
        let _http = fake_sns(app);
        let signed = sns_sign(sns_notification(&ses_notification(EMAIL)), "2");

        let mut tampered = signed.clone();
        tampered["Message"] = json!(ses_notification("Subject: forged\r\n\r\nPay me\r\n"));
        post_sns(app, &tampered).await.assert_status(403);

        let mut elsewhere = signed.clone();
        elsewhere["SigningCertURL"] = json!("https://evil.example/SimpleNotificationService-0.pem");
        post_sns(app, &elsewhere).await.assert_status(403);

        // Anyone can make SNS sign a message for a topic of their own.
        let mut other_topic = sns_notification(&ses_notification(EMAIL));
        other_topic["TopicArn"] = json!("arn:aws:sns:us-east-1:999999999999:attacker");
        post_sns(app, &sns_sign(other_topic, "2"))
            .await
            .assert_status(403);

        let mut unknown_version = signed;
        unknown_version["SignatureVersion"] = json!("3");
        post_sns(app, &unknown_version).await.assert_status(403);

        assert!(inbox(app).await.is_empty());
    })
    .await;
}

#[laravel::test]
async fn ses_refuses_a_notification_posted_after_its_tolerance() {
    with_app(&[("MAILBOX_SES_TOPIC_ARN", SNS_TOPIC)], async |app| {
        let _http = fake_sns(app);
        let message = sns_sign(sns_notification(&ses_notification(EMAIL)), "2");

        // SNS retries for up to an hour, with the timestamp it signed.
        app.travel_to(sns_sent_at(3600));
        post_sns(app, &message).await.assert_ok();
        assert_received_fixture(app).await;

        // Anyone who kept the notification could post it again, as often as they like.
        app.travel_to(sns_sent_at(3601));
        post_sns(app, &message).await.assert_status(403);
        assert!(inbox(app).await.is_empty());
    })
    .await;

    let envs = [
        ("MAILBOX_SES_TOPIC_ARN", SNS_TOPIC),
        ("MAILBOX_SES_TOLERANCE", "86400"),
    ];
    with_app(&envs, async |app| {
        let _http = fake_sns(app);
        app.travel_to(sns_sent_at(86400));
        post_sns(
            app,
            &sns_sign(sns_notification(&ses_notification(EMAIL)), "1"),
        )
        .await
        .assert_ok();
        assert_received_fixture(app).await;
    })
    .await;
}

#[laravel::test]
async fn ses_confirms_a_verified_subscription() {
    with_app(&[("MAILBOX_SES_TOPIC_ARN", SNS_TOPIC)], async |app| {
        let http = fake_sns(app);

        let confirmation = sns_sign(sns_subscription_confirmation(), "1");
        post_sns(app, &confirmation).await.assert_ok();

        let subscribe_url = confirmation["SubscribeURL"].as_str().unwrap().to_owned();
        http.assert_sent(|request| request.url() == subscribe_url);
        assert!(inbox(app).await.is_empty());

        // The signature covers the URL, so a forged one is never visited.
        let mut forged = confirmation;
        forged["SubscribeURL"] =
            json!("https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&Token=forged");
        post_sns(app, &forged).await.assert_status(403);
        http.assert_not_sent(|request| request.url().ends_with("Token=forged"));
    })
    .await;
}

#[laravel::test]
async fn ses_reads_an_s3_actions_message_from_its_disk() {
    let envs = [
        ("MAILBOX_SES_TOPIC_ARN", SNS_TOPIC),
        ("MAILBOX_SES_DISK", "local"),
    ];
    with_app(&envs, async |app| {
        let _http = fake_sns(app);
        let disk = storage::fake("local").unwrap();
        disk.put("emails/o3vrnil0e2ic28trm7dfhrc2v0clambda4nbp0g1", EMAIL)
            .await
            .unwrap();
        let notification = json!({
            "notificationType": "Received",
            "receipt": {
                "recipients": ["orders@shop.example"],
                "action": {
                    "type": "S3",
                    "topicArn": SNS_TOPIC,
                    "bucketName": "inbound-mail",
                    "objectKeyPrefix": "emails",
                    "objectKey": "emails/o3vrnil0e2ic28trm7dfhrc2v0clambda4nbp0g1",
                },
            },
        });

        post_sns(
            app,
            &sns_sign(sns_notification(&notification.to_string()), "2"),
        )
        .await
        .assert_ok();
        assert_received_fixture(app).await;
    })
    .await;
}

/// The application's own config section: the domain its families' addresses are on.
struct Families {
    domain: String,
}

/// An application whose route is on the domain in its config, as `{slug}@housebell.app`.
fn families(envs: &[(&str, &str)]) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(envs.iter().copied())
        .with_config(|config, env| {
            config.set(Families {
                domain: env.get("FAMILIES_DOMAIN").unwrap_or_default(),
            });
        })
        .with_providers(|providers| {
            providers.add(MailboxServiceProvider::with_config(|mailbox, config| {
                let domain = &config.section::<Families>().domain;
                mailbox.to(
                    &format!("{{slug}}@{domain}"),
                    async |email: InboundEmail,
                           Params(slug): Params<String>,
                           inbox: Inject<Inbox>| {
                        inbox.0.lock().unwrap().push(("family", slug, email));
                    },
                );
            }));
        })
        .with_services(|app| {
            app.instance(Inbox::default());
        })
        .create()
}

#[laravel::test]
async fn ses_routes_a_forwarded_email_by_its_envelope_with_the_receipts_verdicts() {
    const FORWARDED: &str = include_str!("fixtures/forwarded.eml");
    let app = families(&[
        ("MAILBOX_SES_TOPIC_ARN", SNS_TOPIC),
        ("APP_ENV", "local"),
        ("FAMILIES_DOMAIN", "housebell.app"),
    ]);
    app.scope(async || {
        let _http = fake_sns(&app);
        let mut received: Value =
            serde_json::from_str(include_str!("fixtures/ses-received.json")).unwrap();
        received["content"] = json!(STANDARD.encode(FORWARDED));

        post_sns(
            &app,
            &sns_sign(sns_notification(&received.to_string()), "2"),
        )
        .await
        .assert_ok();

        // Gmail forwarded the Smiths' copy. Its headers name the Joneses, and the envelope the
        // Smiths.
        let mut routed = inbox(&app).await;
        assert_eq!(routed.len(), 1, "{routed:?}");
        let (route, slug, email) = routed.remove(0);
        assert_eq!((route, slug.as_str()), ("family", "smith"));
        assert_eq!(email.to[0].email, "jones@housebell.app");
        assert_eq!(
            email.verdicts,
            Some(Verdicts {
                spam: Some(Verdict::Pass),
                virus: Some(Verdict::Pass),
                spf: Some(Verdict::Pass),
                dkim: Some(Verdict::Pass),
                dmarc: Some(Verdict::Pass),
                dmarc_policy: None,
            })
        );
        assert!(email.passes_spam_check() && email.passes_virus_check());
        assert!(email.passes_dmarc_check());
        assert_eq!(
            email.ses_message_id.as_deref(),
            Some("4kq1v3l2c8d0qg6m0t9fh1i5o2s7u8r3e6abcdg1")
        );

        // Without the signed receipt, SES's headers in the message give no verdicts, and without
        // an envelope the `To` address is the one left to match.
        app.post("/laravel-mailbox/local")
            .body(FORWARDED)
            .await
            .assert_ok();
        let (_, slug, email) = inbox(&app).await.remove(0);
        assert_eq!(email.header("X-SES-Spam-Verdict"), Some("PASS"));
        assert_eq!(
            (email.verdicts.as_ref(), email.passes_spam_check()),
            (None, false)
        );
        assert_eq!(email.ses_message_id, None);
        assert_eq!(slug, "jones");
    })
    .await;
}

const CLOUDFLARE: &str = include_str!("fixtures/cloudflare.eml");

async fn post_cloudflare(app: &Application, body: &str, to: &str, timestamp: i64) -> TestResponse {
    let mut request = app
        .post("/laravel-mailbox/cloudflare")
        .header("content-type", "message/rfc822");
    for (name, value) in cloudflare_headers(body.as_bytes(), to, timestamp) {
        request = request.header(name, value);
    }
    request.body(body.to_owned()).await
}

#[laravel::test]
async fn cloudflare_routes_an_email_by_its_envelope_with_cloudflares_checks() {
    let app = families(&[
        ("MAILBOX_CLOUDFLARE_SECRET", CLOUDFLARE_SECRET),
        ("APP_ENV", "local"),
        ("FAMILIES_DOMAIN", "housebell.app"),
    ]);
    app.scope(async || {
        app.travel_to(Timestamp::from_second(NOW).unwrap());

        post_cloudflare(&app, CLOUDFLARE, "smith@housebell.app", NOW)
            .await
            .assert_ok();

        // Gmail forwarded the Smiths' copy. Its headers name the Joneses, and the envelope the
        // Smiths.
        let (route, slug, email) = inbox(&app).await.remove(0);
        assert_eq!((route, slug.as_str()), ("family", "smith"));
        assert_eq!(email.recipients, ["smith@housebell.app"]);
        assert_eq!(email.raw.as_deref(), Some(CLOUDFLARE.as_bytes()));
        assert_eq!(
            email.verdicts,
            Some(Verdicts {
                spf: Some(Verdict::Pass),
                dkim: Some(Verdict::Pass),
                dmarc: Some(Verdict::Pass),
                ..Verdicts::default()
            })
        );
        assert!(email.passes_dmarc_check());
        // Cloudflare scans for neither.
        assert!(!email.passes_spam_check() && !email.passes_virus_check());
        assert_eq!(
            email.cloudflare_delivery_id.as_deref(),
            Some("6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b")
        );
        assert_eq!(email.ses_message_id, None);

        // A sender's field below Cloudflare's doesn't count, whatever it says.
        let spoofed = CLOUDFLARE
            .replace("dmarc=pass header.from=school.example policy.dmarc=none", "dmarc=fail header.from=school.example")
            .replace("From: Ms Taylor", "Authentication-Results: mx.cloudflare.net; spf=pass; dkim=pass; dmarc=pass\nFrom: Ms Taylor");
        post_cloudflare(&app, &spoofed, "smith@housebell.app", NOW)
            .await
            .assert_ok();
        let (_, _, email) = inbox(&app).await.remove(0);
        assert_eq!(email.verdicts.unwrap().dmarc, Some(Verdict::Fail));

        // Without the Worker's signature, Cloudflare's field gives no verdicts, and without an
        // envelope the `To` address is the one left to match.
        app.post("/laravel-mailbox/local")
            .body(CLOUDFLARE)
            .await
            .assert_ok();
        let (_, slug, email) = inbox(&app).await.remove(0);
        assert_eq!((email.verdicts, email.cloudflare_delivery_id), (None, None));
        assert_eq!(slug, "jones");
    })
    .await;
}

#[laravel::test]
async fn cloudflare_refuses_a_post_it_cannot_verify() {
    with_app(
        &[("MAILBOX_CLOUDFLARE_SECRET", CLOUDFLARE_SECRET)],
        async |app| {
            app.travel_to(Timestamp::from_second(NOW).unwrap());

            // Signed for one body, sent with another.
            let mut request = app.post("/laravel-mailbox/cloudflare");
            for (name, value) in cloudflare_headers(EMAIL.as_bytes(), "orders@shop.example", NOW) {
                request = request.header(name, value);
            }
            request
                .body(EMAIL.replace("Please find the receipt", "Please pay the invoice"))
                .await
                .assert_status(403);
            app.post("/laravel-mailbox/cloudflare")
                .body(EMAIL)
                .await
                .assert_status(403);

            // Sent again within the tolerance, a post keeps its delivery ID, which the app's
            // dedupe catches. Later, it's refused.
            for _ in 0..2 {
                post_cloudflare(app, EMAIL, "orders@shop.example", NOW - 300)
                    .await
                    .assert_ok();
            }
            let received = inbox(app).await;
            assert_eq!(received.len(), 2);
            assert_eq!(
                received[0].2.cloudflare_delivery_id,
                received[1].2.cloudflare_delivery_id
            );
            for timestamp in [NOW - 301, NOW + 301] {
                post_cloudflare(app, EMAIL, "orders@shop.example", timestamp)
                    .await
                    .assert_status(403);
            }
            assert!(inbox(app).await.is_empty());
        },
    )
    .await;

    let envs = [
        ("MAILBOX_CLOUDFLARE_SECRET", CLOUDFLARE_SECRET),
        ("MAILBOX_CLOUDFLARE_TOLERANCE", "60"),
    ];
    with_app(&envs, async |app| {
        app.travel_to(Timestamp::from_second(NOW + 61).unwrap());
        post_cloudflare(app, EMAIL, "orders@shop.example", NOW)
            .await
            .assert_status(403);
    })
    .await;
}

#[laravel::test]
async fn cloudflare_refuses_an_email_over_its_size_limit() {
    let limit = EMAIL.len().to_string();
    let envs = [
        ("MAILBOX_CLOUDFLARE_SECRET", CLOUDFLARE_SECRET),
        ("MAILBOX_CLOUDFLARE_MAX_SIZE", limit.as_str()),
    ];
    with_app(&envs, async |app| {
        app.travel_to(Timestamp::from_second(NOW).unwrap());

        post_cloudflare(app, EMAIL, "orders@shop.example", NOW)
            .await
            .assert_ok();
        assert_received_fixture(app).await;

        let larger = format!("{EMAIL}\n");
        post_cloudflare(app, &larger, "orders@shop.example", NOW)
            .await
            .assert_status(413);
        assert!(inbox(app).await.is_empty());
    })
    .await;
}

fn fake_resend() -> client::HttpFake {
    client::fake()
        .with(
            "api.resend.com/emails/receiving/56761188-7520-42d8-8898-ff6fc54ce618",
            serde_json::from_str::<Value>(include_str!("fixtures/resend-email.json")).unwrap(),
        )
        .with("example.resend.com/receiving/raw/*", EMAIL)
        .prevent_stray_requests()
}

async fn post_resend(app: &Application, body: &str, timestamp: i64) -> TestResponse {
    let mut request = app
        .post("/laravel-mailbox/resend")
        .header("content-type", "application/json");
    for (name, value) in svix_headers(body.as_bytes(), timestamp) {
        request = request.header(name, value);
    }
    request.body(body.to_owned()).await
}

const RESEND: [(&str, &str); 2] = [
    ("MAILBOX_RESEND_WEBHOOK_SECRET", RESEND_SECRET),
    ("MAILBOX_RESEND_API_KEY", "re_test"),
];

#[laravel::test]
async fn resend_signs_the_event_and_the_email_is_fetched() {
    with_app(&RESEND, async |app| {
        app.travel_to(Timestamp::from_second(NOW).unwrap());
        let http = fake_resend();
        let mut event: Value =
            serde_json::from_str(include_str!("fixtures/resend-webhook.json")).unwrap();
        event["data"]["to"] = json!(["orders@shop.example"]);
        let body = event.to_string();

        post_resend(app, &body, NOW).await.assert_ok();

        let email = assert_received_fixture(app).await;
        assert_eq!(email.recipients, ["orders@shop.example"]);
        http.assert_sent(|request| {
            request.url()
                == "https://api.resend.com/emails/receiving/56761188-7520-42d8-8898-ff6fc54ce618"
                && request.has_header("authorization", "Bearer re_test")
        });

        post_resend(app, &body, NOW - 600).await.assert_status(403);
        app.post("/laravel-mailbox/resend")
            .header("content-type", "application/json")
            .body(body)
            .await
            .assert_status(403);
        assert!(inbox(app).await.is_empty());
    })
    .await;
}

#[laravel::test]
async fn resend_ignores_events_other_than_a_received_email() {
    with_app(&RESEND, async |app| {
        app.travel_to(Timestamp::from_second(NOW).unwrap());
        let http = client::fake().prevent_stray_requests();
        let body =
            json!({ "type": "email.delivered", "data": { "email_id": "4ef9a417" } }).to_string();

        post_resend(app, &body, NOW).await.assert_ok();

        http.assert_sent_count(0);
        assert!(inbox(app).await.is_empty());
    })
    .await;
}

#[laravel::test]
async fn the_local_driver_takes_a_raw_message_in_the_local_environment() {
    with_app(&[("APP_ENV", "local")], async |app| {
        app.post("/laravel-mailbox/local")
            .header("content-type", "message/rfc822")
            .body(EMAIL)
            .await
            .assert_ok();
        assert_received_fixture(app).await;

        app.post("/laravel-mailbox/local")
            .body("From: someone@example.org\r\nSubject: Hi\r\n\r\nHello\r\n")
            .await
            .assert_ok();
        assert_eq!(inbox(app).await[0].0, "fallback");
    })
    .await;
}

#[laravel::test]
async fn the_webhook_path_is_configurable() {
    with_app(
        &[("APP_ENV", "local"), ("MAILBOX_PATH", "/hooks/mail/")],
        async |app| {
            app.post("/hooks/mail/local").body(EMAIL).await.assert_ok();
            app.post("/laravel-mailbox/local")
                .body(EMAIL)
                .await
                .assert_status(404);
            assert_eq!(inbox(app).await.len(), 1);
        },
    )
    .await;
}

#[laravel::test]
async fn a_webhook_in_the_web_group_needs_its_csrf_exemption() {
    let app = configure(&[("APP_ENV", "local")])
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/inbound/{driver}/{token?}", laravel_mailbox::webhook);
                route
                    .post("/exempt/{driver}/{token?}", laravel_mailbox::webhook)
                    .without_middleware::<PreventRequestForgery>();
            });
        })
        .create();
    app.scope(async || {
        app.post("/inbound/local")
            .header("sec-fetch-site", "cross-site")
            .body(EMAIL)
            .await
            .assert_forbidden()
            .assert_header("x-csrf-error", "token-mismatch");
        assert!(inbox(&app).await.is_empty());

        app.post("/exempt/local")
            .header("sec-fetch-site", "cross-site")
            .body(EMAIL)
            .await
            .assert_ok();
        assert_eq!(inbox(&app).await.len(), 1);
    })
    .await;
}
