use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::storage;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::drivers::sns;
use crate::http::webhook::{self, MAX_BODY, Webhook, not_configured, rejected};
use crate::{InboundEmail, MailboxConfig, Verdicts};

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
    message.check_timestamp(laravel::now().timestamp(), config.ses_tolerance)?;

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
    mail: Option<Mail>,
    receipt: Option<Receipt>,
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mail {
    message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    #[serde(default)]
    recipients: Vec<String>,
    action: Action,
    spam_verdict: Option<Value>,
    virus_verdict: Option<Value>,
    spf_verdict: Option<Value>,
    dkim_verdict: Option<Value>,
    dmarc_verdict: Option<Value>,
    dmarc_policy: Option<Value>,
}

impl Receipt {
    /// The verdicts, each `{ "status": "PASS" }`. A value SES adds later reads as none, rather
    /// than refusing the email.
    fn verdicts(&self) -> Verdicts {
        let status =
            |verdict: &Option<Value>| known(verdict.as_ref().map(|verdict| &verdict["status"]));

        Verdicts {
            spam: status(&self.spam_verdict),
            virus: status(&self.virus_verdict),
            spf: status(&self.spf_verdict),
            dkim: status(&self.dkim_verdict),
            dmarc: status(&self.dmarc_verdict),
            dmarc_policy: known(self.dmarc_policy.as_ref()),
        }
    }
}

fn known<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    T::deserialize(value?).ok()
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
    let verdicts = receipt.verdicts();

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
    email.verdicts = Some(verdicts);
    email.ses_message_id = notification.mail.and_then(|mail| mail.message_id);

    Ok(Some(email))
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;
    use serde_json::json;

    use super::*;
    use crate::{DmarcPolicy, Verdict};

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
            assert_eq!(
                email.ses_message_id.as_deref(),
                Some("o3vrnil0e2ic28trm7dfhrc2v0clambda4nbp0g1")
            );
        }
    }

    #[tokio::test]
    async fn the_receipts_verdicts_are_kept() {
        let mut sample: Value = serde_json::from_str(&received(
            json!({ "type": "SNS", "topicArn": "arn", "encoding": "UTF8" }),
            Some(EMAIL),
        ))
        .unwrap();
        sample["receipt"]["spamVerdict"] = json!({ "status": "PASS" });
        sample["receipt"]["virusVerdict"] = json!({ "status": "DISABLED" });
        sample["receipt"]["spfVerdict"] = json!({ "status": "GRAY" });
        sample["receipt"]["dkimVerdict"] = json!({ "status": "PROCESSING_FAILED" });
        sample["receipt"]["dmarcVerdict"] = json!({ "status": "FAIL" });
        sample["receipt"]["dmarcPolicy"] = json!("quarantine");

        let email = notification(&config(), &sample.to_string())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            email.verdicts,
            Some(Verdicts {
                spam: Some(Verdict::Pass),
                virus: Some(Verdict::Disabled),
                spf: Some(Verdict::Gray),
                dkim: Some(Verdict::ProcessingFailed),
                dmarc: Some(Verdict::Fail),
                dmarc_policy: Some(DmarcPolicy::Quarantine),
            })
        );

        // A status or a policy SES adds later doesn't refuse the email.
        sample["receipt"]["spamVerdict"] = json!({ "status": "SUSPICIOUS" });
        sample["receipt"]["dmarcPolicy"] = json!("drop");
        sample["receipt"]
            .as_object_mut()
            .unwrap()
            .remove("virusVerdict");
        let verdicts = notification(&config(), &sample.to_string())
            .await
            .unwrap()
            .unwrap()
            .verdicts
            .unwrap();
        assert_eq!(
            (verdicts.spam, verdicts.virus, verdicts.dmarc_policy),
            (None, None, None)
        );
        assert_eq!(verdicts.dmarc, Some(Verdict::Fail));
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
