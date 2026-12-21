use ring::{digest, hmac};

use crate::http::auth::same;
use crate::http::webhook::{self, Webhook, hex, not_configured, rejected};
use crate::{InboundEmail, MailboxConfig, Verdict, Verdicts};

/// A Cloudflare Email Routing email, which the Email Worker in `cloudflare/worker.js` posts raw,
/// with its envelope, signed with the secret the two share. Each post carries one envelope
/// recipient.
pub(crate) fn receive(config: &MailboxConfig, webhook: &Webhook) -> laravel::Result<InboundEmail> {
    let Some(secret) = &config.cloudflare_secret else {
        return Err(not_configured("cloudflare", "MAILBOX_CLOUDFLARE_SECRET"));
    };
    if webhook.body.len() as u64 > config.cloudflare_max_size {
        return Err(laravel::abort(413));
    }
    let delivery = verify(
        secret,
        webhook,
        laravel::now().timestamp().as_second(),
        config.cloudflare_tolerance,
    )?;

    let mut email = webhook::mime(&webhook.body)?;
    email.recipients = vec![delivery.to];
    email.verdicts = verdicts(&email);
    email.cloudflare_delivery_id = Some(delivery.id);

    Ok(email)
}

/// The Worker's ID for the delivery, and its envelope recipient.
#[derive(Debug)]
struct Delivery {
    id: String,
    to: String,
}

/// Checks the Worker's HMAC-SHA256, keyed with the secret, of the timestamp, the delivery's ID,
/// the envelope's sender and recipient, and the hex SHA-256 of the body, one per line.
fn verify(secret: &str, webhook: &Webhook, now: i64, tolerance: u64) -> laravel::Result<Delivery> {
    let (Some(timestamp), Some(id), Some(from), Some(to), Some(signature)) = (
        webhook.header("x-mailbox-timestamp"),
        webhook.header("x-mailbox-id"),
        webhook.header("x-mailbox-from"),
        webhook.header("x-mailbox-to"),
        webhook.header("x-mailbox-signature"),
    ) else {
        return Err(rejected("cloudflare", "the request isn't signed"));
    };
    let body = hex(digest::digest(&digest::SHA256, &webhook.body).as_ref());
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
        [timestamp, id, from, to, &body].join("\n").as_bytes(),
    );
    if !same(signature, &hex(tag.as_ref())) {
        return Err(rejected("cloudflare", "the signature doesn't match"));
    }
    let signed_at: i64 = timestamp
        .parse()
        .map_err(|_| rejected("cloudflare", "the timestamp isn't a number"))?;
    if now.abs_diff(signed_at) > tolerance {
        return Err(rejected(
            "cloudflare",
            "the post was signed more than MAILBOX_CLOUDFLARE_TOLERANCE seconds from now",
        ));
    }

    // The Worker percent-encodes the addresses as `encodeURIComponent` does, which escapes `&`,
    // `=` and `+`, so the form decoder gives the address back whole.
    let to = url::form_urlencoded::parse(to.as_bytes())
        .map(|(to, _)| to)
        .collect();

    Ok(Delivery {
        id: id.to_owned(),
        to,
    })
}

/// Cloudflare's SPF, DKIM and DMARC results, from the message's first `Authentication-Results`
/// field, which Cloudflare prepends, and only when its `authserv-id` is `mx.cloudflare.net`. A
/// sender can write such fields too, below Cloudflare's, so the later ones are never read.
/// Cloudflare doesn't scan for spam or viruses, so those stay `None`.
fn verdicts(email: &InboundEmail) -> Option<Verdicts> {
    let mut parts = parts(email.header("authentication-results")?)?.into_iter();
    let authserv_id = parts.next()?;
    if !authserv_id
        .split_whitespace()
        .next()?
        .trim_matches('"')
        .eq_ignore_ascii_case("mx.cloudflare.net")
    {
        return None;
    }

    let mut checks = Vec::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() || part.eq_ignore_ascii_case("none") {
            continue;
        }
        // `method[/version]=result [reason=..] [ptype.property=value ..]`
        let (method, rest) = part.split_once('=')?;
        let mut words = rest.split_whitespace();
        let result = words.next()?;
        checks.push(Check {
            method: method.split('/').next()?.trim().to_ascii_lowercase(),
            verdict: verdict(result),
            mail_from: words.any(|word| word.to_ascii_lowercase().starts_with("smtp.mailfrom")),
        });
    }
    let pick = |method: &str| {
        let mut found: Vec<&Check> = checks
            .iter()
            .filter(|check| check.method == method)
            .collect();
        // SPF can check the HELO name as well as the MAIL FROM address, which is the one that
        // counts.
        if found.iter().any(|check| check.mail_from) {
            found.retain(|check| check.mail_from);
        }
        // DKIM gives a result for each signature, and one that verified is a pass.
        found
            .iter()
            .find(|check| check.verdict == Some(Verdict::Pass))
            .or(found.first())
            .and_then(|check| check.verdict)
    };

    Some(Verdicts {
        spf: pick("spf"),
        dkim: pick("dkim"),
        dmarc: pick("dmarc"),
        ..Verdicts::default()
    })
}

/// One `method=result` of an `Authentication-Results` field.
struct Check {
    method: String,
    verdict: Option<Verdict>,
    /// Whether it names `smtp.mailfrom`, the address SPF checked.
    mail_from: bool,
}

/// RFC 8601's results as SES's verdicts. `softfail`, `neutral` and `none` mean the check couldn't
/// tell, as SES's `GRAY` does.
fn verdict(result: &str) -> Option<Verdict> {
    match result.to_ascii_lowercase().as_str() {
        "pass" => Some(Verdict::Pass),
        "fail" | "policy" => Some(Verdict::Fail),
        "softfail" | "neutral" | "none" => Some(Verdict::Gray),
        "temperror" | "permerror" => Some(Verdict::ProcessingFailed),
        _ => None,
    }
}

/// A field's `;`-separated parts, without its comments, `(..)`, which can nest and hold a `;`, as
/// a quoted string can. `None` when a comment or a quoted string doesn't close.
fn parts(field: &str) -> Option<Vec<String>> {
    let mut parts = vec![String::new()];
    let (mut depth, mut quoted, mut escaped) = (0_u32, false, false);
    for c in field.chars() {
        if c == ';' && depth == 0 && !quoted {
            parts.push(String::new());
            continue;
        }
        let part = parts.last_mut()?;
        if escaped {
            escaped = false;
        } else if c == '\\' && (quoted || depth > 0) {
            escaped = true;
        } else if depth > 0 {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                part.push(' ');
            }
            continue;
        } else if c == '(' && !quoted {
            depth = 1;
            continue;
        } else if c == '"' {
            quoted = !quoted;
        }
        if depth == 0 {
            part.push(c);
        }
    }

    (depth == 0 && !quoted && !escaped).then_some(parts)
}

#[cfg(test)]
mod tests {
    use laravel::axum::http::HeaderMap;

    use super::*;
    use crate::common::{CLOUDFLARE_SECRET, cloudflare_headers};

    const NOW: i64 = 1_800_000_000;
    const BODY: &[u8] = b"Subject: Hi\r\nMessage-ID: <hi@example.com>\r\n\r\nHello\r\n";

    fn webhook(body: &[u8], headers: &[(&'static str, String)]) -> Webhook {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, value.parse().unwrap());
        }
        Webhook {
            headers: map,
            token: None,
            body: body.to_vec().into(),
        }
    }

    fn signed(body: &[u8], to: &str, timestamp: i64) -> Webhook {
        webhook(body, &cloudflare_headers(body, to, timestamp))
    }

    fn status(result: laravel::Result<Delivery>) -> u16 {
        result.unwrap_err().status().as_u16()
    }

    #[test]
    fn a_post_signed_with_the_secret_is_accepted() {
        let delivery = verify(
            CLOUDFLARE_SECRET,
            &signed(BODY, "smith+school@housebell.app", NOW),
            NOW,
            300,
        )
        .unwrap();

        assert_eq!(delivery.to, "smith+school@housebell.app");
        assert_eq!(delivery.id, "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b");
        for timestamp in [NOW - 300, NOW + 300] {
            verify(
                CLOUDFLARE_SECRET,
                &signed(BODY, "smith@housebell.app", timestamp),
                NOW,
                300,
            )
            .unwrap();
        }
    }

    /// The request that `cloudflare/worker.test.js` checks the Worker makes, so the two sign
    /// alike.
    #[test]
    fn the_workers_signature_is_accepted() {
        let raw = b"From: ada@example.com\r\nTo: orders@shop.example\r\nSubject: Hi\r\nMessage-ID: <hi@example.com>\r\n\r\nHello\r\n";
        let headers = [
            ("x-mailbox-timestamp", "1800000000".to_owned()),
            (
                "x-mailbox-id",
                "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b".to_owned(),
            ),
            ("x-mailbox-from", "ada%2Bnews%40example.com".to_owned()),
            ("x-mailbox-to", "orders%40shop.example".to_owned()),
            (
                "x-mailbox-signature",
                "507d4abc61fa0a22be115218173d70e29a927b94eecc8f43cfa98f5d1d9fe451".to_owned(),
            ),
        ];

        let delivery = verify(CLOUDFLARE_SECRET, &webhook(raw, &headers), NOW, 300).unwrap();
        assert_eq!(delivery.to, "orders@shop.example");
    }

    #[test]
    fn a_tampered_stale_or_unsigned_post_is_refused() {
        let post = signed(BODY, "smith@housebell.app", NOW);

        // Another body, or another recipient, under the same signature.
        let other_body = webhook(
            b"Subject: Hi\r\n\r\nSend the money\r\n",
            &cloudflare_headers(BODY, "smith@housebell.app", NOW),
        );
        assert_eq!(
            status(verify(CLOUDFLARE_SECRET, &other_body, NOW, 300)),
            403
        );
        let mut other_recipient = cloudflare_headers(BODY, "smith@housebell.app", NOW);
        other_recipient[3].1 = "jones%40housebell.app".to_owned();
        assert_eq!(
            status(verify(
                CLOUDFLARE_SECRET,
                &webhook(BODY, &other_recipient),
                NOW,
                300
            )),
            403
        );

        // The same post, kept and sent again later.
        assert_eq!(
            status(verify(CLOUDFLARE_SECRET, &post, NOW + 301, 300)),
            403
        );
        assert_eq!(
            status(verify(CLOUDFLARE_SECRET, &post, NOW - 301, 300)),
            403
        );

        assert_eq!(status(verify("another-secret", &post, NOW, 300)), 403);
        assert_eq!(
            status(verify(CLOUDFLARE_SECRET, &webhook(BODY, &[]), NOW, 300)),
            403
        );
    }

    fn checks(fields: &str) -> Option<Verdicts> {
        let raw = format!("{fields}From: ada@example.com\r\nSubject: Hi\r\n\r\nHello\r\n");
        verdicts(&InboundEmail::from_mime(raw).unwrap())
    }

    fn spf_dkim_dmarc(verdicts: Option<Verdicts>) -> Option<[Option<Verdict>; 3]> {
        verdicts.map(|verdicts| {
            assert_eq!(
                (verdicts.spam, verdicts.virus, verdicts.dmarc_policy),
                (None, None, None)
            );
            [verdicts.spf, verdicts.dkim, verdicts.dmarc]
        })
    }

    #[test]
    fn only_cloudflares_first_field_gives_verdicts() {
        use Verdict::*;

        // A sender wrote a passing field below Cloudflare's.
        let forged = "Authentication-Results: mx.cloudflare.net;\r\n\tspf=pass smtp.mailfrom=bulk@mailer.example;\r\n\tdkim=none;\r\n\tdmarc=fail header.from=bank.example\r\nAuthentication-Results: mx.cloudflare.net; spf=pass; dkim=pass; dmarc=pass\r\n";
        assert_eq!(
            spf_dkim_dmarc(checks(forged)),
            Some([Some(Pass), Some(Gray), Some(Fail)])
        );

        // No field, a first field another server wrote, or one that doesn't parse: none.
        assert_eq!(checks(""), None);
        let foreign = "Authentication-Results: mx.google.com; spf=pass; dkim=pass; dmarc=pass\r\nAuthentication-Results: mx.cloudflare.net; spf=pass; dkim=pass; dmarc=pass\r\n";
        assert_eq!(checks(foreign), None);
        let unclosed =
            "Authentication-Results: mx.cloudflare.net; spf=pass (unclosed; dkim=pass\r\n";
        assert_eq!(checks(unclosed), None);
        let no_result = "Authentication-Results: mx.cloudflare.net; spf pass\r\n";
        assert_eq!(checks(no_result), None);

        // Cloudflare ran no checks.
        assert_eq!(
            spf_dkim_dmarc(checks(
                "Authentication-Results: mx.cloudflare.net 1; none\r\n"
            )),
            Some([None, None, None])
        );
    }

    #[test]
    fn each_result_reads_as_a_verdict() {
        use Verdict::*;

        // Comments can hold `;` and `=`, a quoted string can too, and the authserv-id can be
        // quoted.
        let field = "Authentication-Results: \"MX.Cloudflare.NET\";\r\n dkim=fail (bad; signature=yes) header.d=a.example;\r\n dkim=pass header.d=b.example header.s=\"s;1\";\r\n spf=pass smtp.helo=mail.mailer.example;\r\n spf = softfail (mx.cloudflare.net: domain of transitioning bulk@mailer.example) smtp.mailfrom=bulk@mailer.example;\r\n dmarc=temperror header.from=mailer.example;\r\n arc=none\r\n";
        assert_eq!(
            spf_dkim_dmarc(checks(field)),
            Some([Some(Gray), Some(Pass), Some(ProcessingFailed)])
        );

        assert_eq!(verdict("NEUTRAL"), Some(Gray));
        assert_eq!(verdict("none"), Some(Gray));
        assert_eq!(verdict("policy"), Some(Fail));
        assert_eq!(verdict("permerror"), Some(ProcessingFailed));
        assert_eq!(verdict("discard"), None);
    }

    #[test]
    fn comments_nest_and_quoted_pairs_escape() {
        assert_eq!(
            parts(r#"a (b (c; d) \) e) f; g="h\";i"; j"#).unwrap(),
            ["a   f", r#" g="h\";i""#, " j"]
        );
        assert_eq!(parts("a \"b"), None);
        assert_eq!(parts("a (b"), None);
    }
}
