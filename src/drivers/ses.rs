use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::storage;
use serde::Deserialize;

use crate::drivers::sns;
use crate::http::webhook::{self, MAX_BODY, Webhook, not_configured, rejected};
use crate::{InboundEmail, MailboxConfig};

/// An SES receipt rule's notification, which SNS signs and posts.
///
/// An SNS action puts the raw message in the notification. An S3 action puts the message in a
/// bucket, and the notification names its object. A subscription confirmation is confirmed, and
/// gives no email.
pub(crate) async fn receive(
    config: &MailboxConfig,
    webhook: &Webhook,
) -> laravel::Result<Option<InboundEmail>> {
    if config.ses_topic_arns.is_empty() {
        return Err(not_configured("ses", "MAILBOX_SES_TOPIC_ARN"));
    }
    let message: sns::Message = webhook.json()?;
    if !config.ses_topic_arns.contains(&message.topic_arn) {
        return Err(rejected("ses", "the topic isn't in MAILBOX_SES_TOPIC_ARN"));
    }
    message.verify().await?;

    match message.kind.as_str() {
        "SubscriptionConfirmation" => {
            message.confirm().await?;
            Ok(None)
        }
        "Notification" => notification(config, &message.message).await,
        _ => Ok(None),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Notification {
    notification_type: String,
    receipt: Option<Receipt>,
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    #[serde(default)]
    recipients: Vec<String>,
    action: Action,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Action {
    #[serde(rename = "type")]
    kind: String,
    encoding: Option<String>,
    object_key: Option<String>,
}

/// The email a `Received` notification carries or names. SES's other notifications, such as the
/// one that tests a new receipt rule, give none.
async fn notification(
    config: &MailboxConfig,
    message: &str,
) -> laravel::Result<Option<InboundEmail>> {
    let notification: Notification = serde_json::from_str(message).map_err(|error| {
        laravel::abort_with(400, format!("The SES notification doesn't parse: {error}"))
    })?;
    let Some(receipt) = notification
        .receipt
        .filter(|_| notification.notification_type == "Received")
    else {
        return Ok(None);
    };

    let raw = match (notification.content, receipt.action.object_key) {
        (Some(content), _) if receipt.action.encoding.as_deref() == Some("BASE64") => STANDARD
            .decode(content.trim())
            .map_err(|_| laravel::abort_with(400, "The SES content isn't base64."))?,
        (Some(content), _) => content.into_bytes(),
        (None, Some(key)) if receipt.action.kind == "S3" => {
            let Some(disk) = &config.ses_disk else {
                return Err(not_configured("ses", "MAILBOX_SES_DISK"));
            };
            storage::disk(disk)?
                .get_with_limit(&key, MAX_BODY as u64)
                .await?
                .to_vec()
        }
        _ => {
            return Err(laravel::abort_with(
                400,
                "The SES notification has no content and no S3 object.",
            ));
        }
    };
    let mut email = webhook::mime(&raw)?;
    email.recipients = receipt.recipients;

    Ok(Some(email))
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;
    use serde_json::json;

    use super::*;

    const EMAIL: &str = include_str!("../../tests/fixtures/email.eml");

    fn config() -> MailboxConfig {
        MailboxConfig::from_env(&Env::from_iter([("MAILBOX_SES_TOPIC_ARN", "arn")]))
    }

    fn received(action: serde_json::Value, content: Option<&str>) -> String {
        json!({
            "notificationType": "Received",
            "mail": { "messageId": "o3vrnil0e2ic28trm7dfhrc2v0clambda4nbp0g1", "source": "ada@example.com" },
            "receipt": { "recipients": ["orders@shop.example"], "action": action },
            "content": content,
        })
        .to_string()
    }

    #[tokio::test]
    async fn an_sns_action_carries_the_message_in_base64_or_utf8() {
        let base64 = received(
            json!({ "type": "SNS", "topicArn": "arn", "encoding": "BASE64" }),
            Some(&STANDARD.encode(EMAIL)),
        );
        let utf8 = received(
            json!({ "type": "SNS", "topicArn": "arn", "encoding": "UTF8" }),
            Some(EMAIL),
        );

        for notification_json in [base64, utf8] {
            let email = notification(&config(), &notification_json)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(email.message_id.as_deref(), Some("order-1042@shop.example"));
            assert_eq!(email.recipients, ["orders@shop.example"]);
            assert_eq!(email.raw.as_deref(), Some(EMAIL.as_bytes()));
        }
    }

    #[tokio::test]
    async fn other_notifications_give_no_email() {
        let setup = json!({ "notificationType": "AMAZON_SES_SETUP_NOTIFICATION" }).to_string();

        assert_eq!(notification(&config(), &setup).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_s3_action_needs_its_disk() {
        let s3 = received(
            json!({ "type": "S3", "topicArn": "arn", "bucketName": "inbound", "objectKey": "emails/abc" }),
            None,
        );

        assert_eq!(
            notification(&config(), &s3).await.unwrap_err().status(),
            404
        );
    }
}
