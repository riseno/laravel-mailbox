use std::sync::LazyLock;

use regex::Regex;

static PARAMETER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([A-Za-z_][A-Za-z0-9_]*)\}").expect("the parameter regex"));

/// A mailbox route's pattern, such as `{user}@example.com` or `Order {id}`.
///
/// It matches a whole address or subject, whatever its case. Each `{name}` matches one or more
/// characters, as few as it can, and the rest of the pattern matches itself.
#[derive(Debug, Clone)]
pub(crate) struct Pattern {
    source: String,
    regex: Regex,
}

impl Pattern {
    /// # Panics
    ///
    /// Panics when the pattern names a parameter twice.
    pub(crate) fn new(pattern: &str) -> Self {
        let mut regex = String::from("(?i)^");
        let mut literal = 0;
        for parameter in PARAMETER.captures_iter(pattern) {
            let whole = parameter.get(0).expect("the whole match");
            regex.push_str(&regex::escape(&pattern[literal..whole.start()]));
            regex.push_str(&format!("(?P<{}>.+?)", &parameter[1]));
            literal = whole.end();
        }
        regex.push_str(&regex::escape(&pattern[literal..]));
        regex.push('$');

        Self {
            source: pattern.to_owned(),
            regex: Regex::new(&regex).unwrap_or_else(|error| {
                panic!("the mailbox pattern `{pattern}` is invalid: {error}")
            }),
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.source
    }

    /// The parameters, in the pattern's order, when `subject` matches.
    pub(crate) fn captures(&self, subject: &str) -> Option<Vec<(String, String)>> {
        let captures = self.regex.captures(subject)?;

        Some(
            self.regex
                .capture_names()
                .flatten()
                .map(|name| (name.to_owned(), captures[name].to_owned()))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn captures(pattern: &str, subject: &str) -> Option<Vec<(String, String)>> {
        Pattern::new(pattern).captures(subject)
    }

    fn params(pairs: &[(&str, &str)]) -> Option<Vec<(String, String)>> {
        Some(
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        )
    }

    #[test]
    fn a_literal_pattern_matches_only_itself_whatever_its_case() {
        assert_eq!(
            captures("support@example.com", "Support@Example.com"),
            params(&[])
        );
        assert_eq!(captures("support@example.com", "support@example.co"), None);
        assert_eq!(
            captures("support@example.com", "xsupport@example.com"),
            None
        );
        // The dot is a dot, not any character.
        assert_eq!(captures("support@example.com", "support@examplexcom"), None);
    }

    #[test]
    fn parameters_capture_their_part_in_order() {
        assert_eq!(
            captures("{user}@example.com", "ada@example.com"),
            params(&[("user", "ada")])
        );
        assert_eq!(
            captures("{user}+{tag}@{domain}", "ada+orders@example.com"),
            params(&[
                ("user", "ada"),
                ("tag", "orders"),
                ("domain", "example.com")
            ])
        );
        assert_eq!(
            captures("Order {id}", "Order 1042"),
            params(&[("id", "1042")])
        );
        assert_eq!(captures("Order {id}", "Order "), None);
        assert_eq!(captures("Order {id}", "Re: Order 1042"), None);
    }

    #[test]
    fn braces_without_a_name_are_literal() {
        assert_eq!(captures("{} {1x}", "{} {1x}"), params(&[]));
    }

    #[test]
    #[should_panic(expected = "the mailbox pattern `{a}{a}` is invalid")]
    fn a_parameter_named_twice_is_a_mistake() {
        Pattern::new("{a}{a}");
    }
}
