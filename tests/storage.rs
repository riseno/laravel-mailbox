//! Keeping each email in `mailbox_inbound_emails`, in the table or on a disk, and
//! `mailbox:clean`. Each test has a SQLite database of its own.

#![cfg(feature = "database")]

use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::db::{self, col};
use laravel::foundation::ApplicationBuilder;
use laravel::storage;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use laravel_mailbox::{InboundEmail, Mailbox, MailboxServiceProvider, TABLE};

const EMAIL: &str = include_str!("fixtures/email.eml");
const NOW: i64 = 1_800_000_000;

/// A database file that no other test of this run uses.
fn database_url() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    format!(
        "sqlite://{}/mailbox-{}-{}.sqlite?mode=rwc",
        env!("CARGO_TARGET_TMPDIR"),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )
}

fn configure(envs: &[(&str, &str)]) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", database_url())
        .with_env("MAILBOX_STORE", "true")
        .with_envs(envs.iter().copied())
        .with_providers(|providers| {
            providers.add(MailboxServiceProvider::new(|mailbox: &mut Mailbox| {
                mailbox.catch_all(async |_: InboundEmail| {});
            }));
        })
        .refresh_database()
}

type Row = (
    Option<String>,
    Option<Vec<u8>>,
    Option<String>,
    Option<String>,
);

async fn rows() -> Vec<Row> {
    db::table(TABLE)
        .select(["message_id", "message", "disk", "path"])
        .order_by("id")
        .get()
        .await
        .unwrap()
}

#[laravel::test]
async fn each_email_is_kept_with_its_raw_message() {
    let app = configure(&[]).create();
    app.scope(async || {
        laravel_mailbox::receive(InboundEmail::from_mime(EMAIL).unwrap())
            .await
            .unwrap();
        // A provider that parsed the email sent no raw message to keep.
        laravel_mailbox::receive(InboundEmail {
            message_id: Some("parsed@example.com".into()),
            ..InboundEmail::default()
        })
        .await
        .unwrap();

        assert_eq!(
            rows().await,
            [
                (
                    Some("order-1042@shop.example".into()),
                    Some(EMAIL.as_bytes().to_vec()),
                    None,
                    None
                ),
                (Some("parsed@example.com".into()), None, None, None),
            ]
        );
    })
    .await;
}

#[laravel::test]
async fn raw_messages_can_be_kept_on_a_disk() {
    let app = configure(&[("MAILBOX_STORE_DISK", "local")]).create();
    app.scope(async || {
        let disk = storage::fake("local").unwrap();

        laravel_mailbox::receive(InboundEmail::from_mime(EMAIL).unwrap())
            .await
            .unwrap();

        let rows = rows().await;
        let [(message_id, message, disk_name, Some(path))] = rows.as_slice() else {
            panic!("one row with a path: {rows:?}");
        };
        assert_eq!(message_id.as_deref(), Some("order-1042@shop.example"));
        assert_eq!((message, disk_name.as_deref()), (&None, Some("local")));
        assert!(
            path.starts_with("mailbox/") && path.ends_with(".eml"),
            "{path}"
        );
        disk.assert_contents(path, EMAIL).await;
    })
    .await;
}

#[laravel::test]
async fn emails_are_not_kept_unless_storing_is_on() {
    let app = configure(&[("MAILBOX_STORE", "false")]).create();
    app.scope(async || {
        laravel_mailbox::receive(InboundEmail::from_mime(EMAIL).unwrap())
            .await
            .unwrap();

        assert!(rows().await.is_empty());
    })
    .await;
}

#[laravel::test]
async fn clean_deletes_the_emails_older_than_the_retention_and_their_files() {
    let app = configure(&[
        ("MAILBOX_STORE_DISK", "local"),
        ("MAILBOX_RETENTION_DAYS", "7"),
    ])
    .create();
    app.scope(async || {
        let disk = storage::fake("local").unwrap();
        let received_at =
            |days_ago: i64| Timestamp::from_second(NOW).unwrap() - (days_ago * 24).hours();
        for (days_ago, id) in [(8, "old@example.com"), (6, "recent@example.com")] {
            app.travel_to(received_at(days_ago));
            let mut email = InboundEmail::from_mime(EMAIL).unwrap();
            email.message_id = Some(id.into());
            laravel_mailbox::receive(email).await.unwrap();
        }
        let old_path: String = db::table(TABLE)
            .filter(col("message_id").eq("old@example.com"))
            .value("path")
            .await
            .unwrap()
            .unwrap();
        app.travel_to(Timestamp::from_second(NOW).unwrap());

        app.command("mailbox:clean")
            .await
            .assert_successful()
            .assert_error_output_contains("Deleted 1 inbound email stored more than 7 days ago.");

        let kept: Vec<Option<String>> = db::table(TABLE).pluck("message_id").await.unwrap();
        assert_eq!(kept, [Some("recent@example.com".to_owned())]);
        disk.assert_missing(&old_path).await;
    })
    .await;
}
