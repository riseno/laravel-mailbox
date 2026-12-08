use laravel::config::Section;
use laravel::console::{Console, command};

use crate::{MailboxConfig, storage};

/// Delete the stored inbound emails older than MAILBOX_RETENTION_DAYS
#[command("mailbox:clean")]
pub(crate) async fn clean(
    console: &mut Console,
    config: Section<MailboxConfig>,
) -> laravel::Result<()> {
    let deleted = storage::clean(&config).await?;
    let emails = if deleted == 1 { "email" } else { "emails" };
    console.success(format!(
        "Deleted {deleted} inbound {emails} stored more than {} days ago.",
        config.retention_days
    ));

    Ok(())
}
