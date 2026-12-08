use laravel::db::{self, col, values};
use laravel::storage;
use laravel::time::ToSpan;

use crate::{InboundEmail, MailboxConfig};

/// The table the migration creates.
pub const TABLE: &str = "mailbox_inbound_emails";

/// Keeps an email: its message ID, and its raw message in the table, or on `MAILBOX_STORE_DISK`
/// with the path in the table. An email whose provider sent no raw message is kept without one.
pub(crate) async fn store(config: &MailboxConfig, email: &InboundEmail) -> laravel::Result<()> {
    let (message, disk, path) = match (&email.raw, &config.store_disk) {
        (Some(raw), Some(disk)) => {
            let path = format!("mailbox/{}.eml", laravel::str::ulid());
            storage::disk(disk)?.put(&path, raw.clone()).await?;
            (None, Some(disk.clone()), Some(path))
        }
        (raw, _) => (raw.clone(), None, None),
    };
    // The column holds 255 characters, and a message ID is rarely longer.
    let message_id = email
        .message_id
        .as_ref()
        .map(|id| id.chars().take(255).collect::<String>());

    db::table(TABLE)
        .insert(values! {
            message_id: message_id,
            message: message,
            disk: disk,
            path: path,
            created_at: laravel::now(),
        })
        .await?;

    Ok(())
}

/// Deletes the emails stored more than `MAILBOX_RETENTION_DAYS` ago, and their files. Returns how
/// many it deleted.
pub(crate) async fn clean(config: &MailboxConfig) -> laravel::Result<u64> {
    let cutoff = laravel::now().checked_sub(i64::from(config.retention_days).days())?;
    let old = db::table(TABLE).filter(col("created_at").lt(cutoff));

    let files: Vec<(String, String)> = old
        .clone()
        .filter(col("path").is_not_null())
        .select(["disk", "path"])
        .get()
        .await?;
    for (disk, path) in files {
        storage::disk(&disk)?.delete(&path).await?;
    }

    old.delete().await
}
