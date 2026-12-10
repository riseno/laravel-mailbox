use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use subtle::ConstantTimeEq;

use crate::MailboxConfig;
use crate::http::webhook::{Webhook, rejected};

/// Whether basic auth credentials or a token are set for the providers that sign nothing.
pub(crate) fn configured(config: &MailboxConfig) -> bool {
    config.http_username.is_some() && config.http_password.is_some() || config.http_token.is_some()
}

/// Checks the basic auth credentials and the token in the URL, whichever are set. Call it only
/// when [`configured`] is true.
pub(crate) fn authorize(
    driver: &str,
    config: &MailboxConfig,
    webhook: &Webhook,
) -> laravel::Result<()> {
    if let (Some(username), Some(password)) = (&config.http_username, &config.http_password) {
        let expected = format!(
            "Basic {}",
            STANDARD.encode(format!("{username}:{password}"))
        );
        let sent = webhook.header("authorization").unwrap_or_default();
        if !same(sent, &expected) {
            tracing::warn!(
                driver,
                "Refused an inbound email webhook without its basic auth credentials"
            );
            return Err(
                laravel::abort(401).with_header("www-authenticate", "Basic realm=\"mailbox\"")
            );
        }
    }
    if let Some(token) = &config.http_token
        && !same(webhook.token.as_deref().unwrap_or_default(), token)
    {
        return Err(rejected(driver, "the URL lacks the token"));
    }

    Ok(())
}

/// Compares secrets in constant time.
pub(crate) fn same(sent: &str, expected: &str) -> bool {
    sent.as_bytes().ct_eq(expected.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use laravel::axum::http::HeaderMap;
    use laravel::config::Env;

    use super::*;

    fn config(variables: &[(&str, &str)]) -> MailboxConfig {
        MailboxConfig::from_env(&Env::from_iter(variables.iter().copied()))
    }

    fn webhook(authorization: Option<&str>, token: Option<&str>) -> Webhook {
        let mut headers = HeaderMap::new();
        if let Some(authorization) = authorization {
            headers.insert("authorization", authorization.parse().unwrap());
        }
        Webhook {
            headers,
            token: token.map(Into::into),
            body: Default::default(),
        }
    }

    fn status(result: laravel::Result<()>) -> u16 {
        result.map_or_else(|error| error.status().as_u16(), |()| 200)
    }

    #[test]
    fn basic_auth_needs_both_credentials() {
        let basic = config(&[
            ("MAILBOX_HTTP_USERNAME", "postmark"),
            ("MAILBOX_HTTP_PASSWORD", "s3cret"),
        ]);
        // `postmark:s3cret`
        let right = webhook(Some("Basic cG9zdG1hcms6czNjcmV0"), None);

        assert!(configured(&basic));
        assert_eq!(status(authorize("postmark", &basic, &right)), 200);
        assert_eq!(
            status(authorize(
                "postmark",
                &basic,
                &webhook(Some("Basic cG9zdG1hcms6"), None)
            )),
            401
        );
        assert_eq!(
            status(authorize("postmark", &basic, &webhook(None, None))),
            401
        );
        assert!(!configured(&config(&[(
            "MAILBOX_HTTP_USERNAME",
            "postmark"
        )])));
    }

    #[test]
    fn the_token_is_the_last_segment_of_the_url() {
        let token = config(&[("MAILBOX_HTTP_TOKEN", "t0ken")]);

        assert!(configured(&token));
        assert_eq!(
            status(authorize("sendgrid", &token, &webhook(None, Some("t0ken")))),
            200
        );
        assert_eq!(
            status(authorize("sendgrid", &token, &webhook(None, Some("t0ke")))),
            403
        );
        assert_eq!(
            status(authorize("sendgrid", &token, &webhook(None, None))),
            403
        );
    }

    #[test]
    fn credentials_and_a_token_are_both_checked() {
        let both = config(&[
            ("MAILBOX_HTTP_USERNAME", "postmark"),
            ("MAILBOX_HTTP_PASSWORD", "s3cret"),
            ("MAILBOX_HTTP_TOKEN", "t0ken"),
        ]);

        let sent = webhook(Some("Basic cG9zdG1hcms6czNjcmV0"), Some("t0ken"));
        assert_eq!(status(authorize("postmark", &both, &sent)), 200);
        assert_eq!(
            status(authorize("postmark", &both, &webhook(None, Some("t0ken")))),
            401
        );
        let without_token = webhook(Some("Basic cG9zdG1hcms6czNjcmV0"), None);
        assert_eq!(status(authorize("postmark", &both, &without_token)), 403);
        assert!(!configured(&config(&[])));
    }
}
