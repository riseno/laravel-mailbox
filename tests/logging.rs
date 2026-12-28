//! What the webhook logs. It's a test binary of its own: tracing caches whether each log line is
//! wanted, and a test in another thread that reaches the same line first can make it skip this
//! test's subscriber.

use std::io;
use std::sync::{Arc, Mutex};

use laravel::testing::prelude::*;
use laravel_mailbox::{InboundEmail, MailboxServiceProvider};

const EMAIL: &str = include_str!("fixtures/email.eml");

/// A log that the test reads back.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[laravel::test]
async fn the_log_names_no_address_subject_or_attachment() {
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_ENV", "local")])
        .with_providers(|providers| {
            providers.add(MailboxServiceProvider::new(|mailbox| {
                mailbox.to("{user}@shop.example", async |_: InboundEmail| {});
            }));
        })
        .create();
    let log = Log::default();
    let writer = log.clone();
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );

    app.scope(async || {
        app.post("/laravel-mailbox/local")
            .body(EMAIL)
            .await
            .assert_ok();
        app.post("/laravel-mailbox/local")
            .body(format!("{}\r\nbody", "X: y\r\n".repeat(100_000)))
            .await
            .assert_ok();
    })
    .await;

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("Received an inbound email"), "{log}");
    assert!(log.contains("driver=\"local\""), "{log}");
    // The SHA-256 of the Message-ID, which ties the line to the email without naming it.
    assert!(
        log.contains("23ed71e227a61bfe7e90372fdf9bca1d8fb5a54b2911340ee4f0ed77978f5d62"),
        "{log}"
    );
    assert!(log.contains("past the parser's limits"), "{log}");
    for private in [
        "ada@example.com",
        "Lovelace",
        "orders@shop.example",
        "support@shop.example",
        "charles@example.com",
        "order-1042",
        "Order 1042",
        "receipt",
    ] {
        assert!(!log.contains(private), "{private} is in the log:\n{log}");
    }
}
