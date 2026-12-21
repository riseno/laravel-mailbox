use std::fmt;

use laravel::config::Section;

/// Where the webhooks are, and the secrets that prove each provider sent them.
///
/// A provider's webhook responds `404` until its secret is set.
#[derive(Clone, Section)]
pub struct MailboxConfig {
    /// The prefix of the webhook routes, which are `{path}/{driver}`.
    #[env("MAILBOX_PATH", default = "/laravel-mailbox")]
    pub path: String,
    /// The basic auth credentials that Postmark's and SendGrid's webhook URLs carry.
    #[env("MAILBOX_HTTP_USERNAME")]
    pub http_username: Option<String>,
    #[env("MAILBOX_HTTP_PASSWORD")]
    pub http_password: Option<String>,
    /// A secret last segment of Postmark's and SendGrid's webhook URLs, such as
    /// `/laravel-mailbox/postmark/{token}`.
    #[env("MAILBOX_HTTP_TOKEN")]
    pub http_token: Option<String>,
    /// The HTTP webhook signing key, from Mailgun's API Security settings.
    #[env("MAILBOX_MAILGUN_SIGNING_KEY", "MAILGUN_WEBHOOK_SIGNING_KEY")]
    pub mailgun_signing_key: Option<String>,
    /// How many seconds from now a Mailgun post may have been signed, a day by default. Mailgun
    /// retries a failed post for eight hours.
    #[env("MAILBOX_MAILGUN_TOLERANCE", default = 86400)]
    pub mailgun_tolerance: u64,
    /// The public key of a SendGrid Inbound Parse security policy, in base64.
    #[env("MAILBOX_SENDGRID_VERIFICATION_KEY")]
    pub sendgrid_verification_key: Option<String>,
    /// How many seconds from now a SendGrid post may have been signed, three days by default.
    /// SendGrid retries a failed post for three days.
    #[env("MAILBOX_SENDGRID_TOLERANCE", default = 259200)]
    pub sendgrid_tolerance: u64,
    /// The ARNs of the SNS topics that SES receipt rules publish to. Signed messages from other
    /// topics are refused, because anyone can make SNS sign a message.
    #[env("MAILBOX_SES_TOPIC_ARN", separator = ",")]
    pub ses_topic_arns: Vec<String>,
    /// How many seconds from now an SNS message may have been sent, an hour by default. One sent
    /// longer ago is refused, so a notification can't be posted again later. SNS retries a
    /// delivery for at most an hour, with the timestamp it signed.
    #[env("MAILBOX_SES_TOLERANCE", default = 3600)]
    pub ses_tolerance: u64,
    /// The disk for the bucket an SES receipt rule's S3 action writes to.
    #[env("MAILBOX_SES_DISK")]
    pub ses_disk: Option<String>,
    /// The webhook's signing secret, `whsec_...`.
    #[env("MAILBOX_RESEND_WEBHOOK_SECRET", "RESEND_WEBHOOK_SECRET")]
    pub resend_webhook_secret: Option<String>,
    /// The API key that fetches each received email.
    #[env("MAILBOX_RESEND_API_KEY", "RESEND_API_KEY")]
    pub resend_api_key: Option<String>,
    /// The secret that the Email Worker in `cloudflare/worker.js` signs each email with, set as
    /// the Worker's `MAILBOX_CLOUDFLARE_SECRET` secret too.
    #[env("MAILBOX_CLOUDFLARE_SECRET")]
    pub cloudflare_secret: Option<String>,
    /// How many seconds from now the Worker may have signed an email, five minutes by default.
    /// The Worker signs each post as it sends it, and never sends it again.
    #[env("MAILBOX_CLOUDFLARE_TOLERANCE", default = 300)]
    pub cloudflare_tolerance: u64,
    /// The largest message the `cloudflare` webhook takes, in bytes, 25 MiB by default, the most
    /// Email Routing receives. A larger one gets `413`, and the Worker bounces it.
    #[env("MAILBOX_CLOUDFLARE_MAX_SIZE", default = 26214400)]
    pub cloudflare_max_size: u64,
    /// Whether to keep each email in `mailbox_inbound_emails`.
    #[cfg(feature = "database")]
    #[env("MAILBOX_STORE", default = false)]
    pub store: bool,
    /// A disk to keep the raw messages on, instead of the table.
    #[cfg(feature = "database")]
    #[env("MAILBOX_STORE_DISK")]
    pub store_disk: Option<String>,
    /// How many days `mailbox:clean` keeps the stored emails for.
    #[cfg(feature = "database")]
    #[env("MAILBOX_RETENTION_DAYS", default = 7)]
    pub retention_days: u32,
}

impl fmt::Debug for MailboxConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret = |value: &Option<String>| value.as_ref().map(|_| "[redacted]");
        let mut debug = f.debug_struct("MailboxConfig");
        debug
            .field("path", &self.path)
            .field("http_username", &self.http_username)
            .field("http_password", &secret(&self.http_password))
            .field("http_token", &secret(&self.http_token))
            .field("mailgun_signing_key", &secret(&self.mailgun_signing_key))
            .field("mailgun_tolerance", &self.mailgun_tolerance)
            .field("sendgrid_verification_key", &self.sendgrid_verification_key)
            .field("sendgrid_tolerance", &self.sendgrid_tolerance)
            .field("ses_topic_arns", &self.ses_topic_arns)
            .field("ses_tolerance", &self.ses_tolerance)
            .field("ses_disk", &self.ses_disk)
            .field(
                "resend_webhook_secret",
                &secret(&self.resend_webhook_secret),
            )
            .field("resend_api_key", &secret(&self.resend_api_key))
            .field("cloudflare_secret", &secret(&self.cloudflare_secret))
            .field("cloudflare_tolerance", &self.cloudflare_tolerance)
            .field("cloudflare_max_size", &self.cloudflare_max_size);
        #[cfg(feature = "database")]
        debug
            .field("store", &self.store)
            .field("store_disk", &self.store_disk)
            .field("retention_days", &self.retention_days);
        debug.finish()
    }
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;

    use super::*;

    #[test]
    fn the_secrets_come_from_the_environment_and_stay_out_of_logs() {
        let env = Env::from_iter([
            ("MAILGUN_WEBHOOK_SIGNING_KEY", "key-mailgun"),
            (
                "MAILBOX_SES_TOPIC_ARN",
                "arn:aws:sns:us-east-1:1:a,arn:aws:sns:us-east-1:1:b",
            ),
            ("RESEND_API_KEY", "re_123"),
            ("MAILBOX_CLOUDFLARE_SECRET", "cf-secret"),
        ]);
        let config = MailboxConfig::from_env(&env);

        assert_eq!(config.path, "/laravel-mailbox");
        assert_eq!(config.mailgun_signing_key.as_deref(), Some("key-mailgun"));
        assert_eq!(config.ses_topic_arns.len(), 2);
        assert_eq!(
            (
                config.mailgun_tolerance,
                config.sendgrid_tolerance,
                config.ses_tolerance
            ),
            (86400, 259200, 3600)
        );
        assert_eq!(
            (config.cloudflare_tolerance, config.cloudflare_max_size),
            (300, 25 * 1024 * 1024)
        );
        assert_eq!(config.resend_api_key.as_deref(), Some("re_123"));
        assert_eq!(config.http_token, None);

        let debug = format!("{config:?}");
        assert!(
            !debug.contains("key-mailgun")
                && !debug.contains("re_123")
                && !debug.contains("cf-secret"),
            "{debug}"
        );
    }
}
