use laravel::db::{AnyTransaction, Driver};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mailbox_inbound_emails", |table| {
            table.id();
            table.string("message_id").nullable().index();
            // The raw message, or null when it's on a disk or the provider sent none.
            table.binary("message").nullable();
            table.string("disk").nullable();
            table.string("path").nullable();
            table.timestamp("created_at").index();
        })
        .await?;

    // A MySQL `blob` holds 64 KB, less than most emails with an attachment.
    if matches!(tx.driver(), Driver::MySql | Driver::MariaDb) {
        tx.query("ALTER TABLE mailbox_inbound_emails MODIFY message LONGBLOB NULL")
            .statement()
            .await?;
    }

    Ok(())
}
