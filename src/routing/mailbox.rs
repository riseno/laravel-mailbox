use std::fmt;

use crate::job::HandleEmail;
use crate::routing::handler::{self, BoxedHandler};
use crate::routing::pattern::Pattern;
use crate::{Handler, InboundEmail};

/// Routes `email` through the application's mailbox, as the webhooks do, and stores it when
/// `MAILBOX_STORE` is on. In a test, it sends an email you built through your routes.
pub async fn receive(email: InboundEmail) -> laravel::Result<()> {
    let mailbox = laravel::container::resolve::<Mailbox>().await?;
    mailbox.receive(&email).await?;

    #[cfg(feature = "database")]
    {
        let config = laravel::config();
        let config = config.section::<crate::MailboxConfig>();
        if config.store {
            crate::storage::store(config, &email).await?;
        }
    }

    Ok(())
}

/// The mailbox routes, which send each email to the handlers whose pattern it matches.
///
/// Write them as a function, as a route file is, and give it to
/// [`MailboxServiceProvider::new`](crate::MailboxServiceProvider::new):
///
/// ```
/// use laravel_mailbox::{InboundEmail, Mailbox, Params};
///
/// pub fn mailboxes(mailbox: &mut Mailbox) {
///     mailbox.to("support@example.com", support);
///     mailbox.from("{user}@partner.example", partner);
///     mailbox.subject("Order {id}", order).queued();
///     mailbox.fallback(unknown);
///     mailbox.catch_all(audit);
/// }
///
/// async fn support(email: InboundEmail) {}
/// async fn partner(email: InboundEmail, Params(user): Params<String>) {}
/// async fn order(email: InboundEmail, Params(id): Params<u64>) -> laravel::Result<()> { Ok(()) }
/// async fn unknown(email: InboundEmail) {}
/// async fn audit(email: InboundEmail) {}
/// ```
///
/// An email runs every route it matches, in the order they were added, each with the parameters
/// of the first address that matched. When it matches none, it runs the fallbacks. Then it runs the
/// catch-alls, whether it matched or not. A handler's error stops the routes after it, and the
/// webhook responds with the error, so the provider sends the email again.
#[derive(Clone, Default)]
pub struct Mailbox {
    routes: Vec<Route>,
}

/// A mailbox route, which [`queued`](Self::queued) runs on the queue.
#[derive(Clone)]
pub struct Route {
    kind: Kind,
    pattern: Option<Pattern>,
    handler: BoxedHandler,
    queued: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    From,
    To,
    Cc,
    Subject,
    Fallback,
    CatchAll,
}

impl Mailbox {
    /// Routes emails whose `From` address matches the pattern, such as `{user}@example.com`.
    pub fn from<H: Handler<A>, A>(&mut self, pattern: &str, handler: H) -> &mut Route {
        self.add(Kind::From, Some(pattern), handler)
    }

    /// Routes emails sent to an address that matches the pattern: one of the envelope's
    /// recipients, where the provider delivered it, then a `To` address, then a `Cc` address.
    /// The envelope comes first, so a forwarded email takes the address it was forwarded to,
    /// rather than an address its headers name.
    pub fn to<H: Handler<A>, A>(&mut self, pattern: &str, handler: H) -> &mut Route {
        self.add(Kind::To, Some(pattern), handler)
    }

    /// Routes emails with a `Cc` address that matches the pattern.
    pub fn cc<H: Handler<A>, A>(&mut self, pattern: &str, handler: H) -> &mut Route {
        self.add(Kind::Cc, Some(pattern), handler)
    }

    /// Routes emails whose subject matches the pattern, such as `Order {id}`.
    pub fn subject<H: Handler<A>, A>(&mut self, pattern: &str, handler: H) -> &mut Route {
        self.add(Kind::Subject, Some(pattern), handler)
    }

    /// Handles the emails that no `from`, `to`, `cc` or `subject` route matches.
    pub fn fallback<H: Handler<A>, A>(&mut self, handler: H) -> &mut Route {
        self.add(Kind::Fallback, None, handler)
    }

    /// Handles every email, after its other routes.
    pub fn catch_all<H: Handler<A>, A>(&mut self, handler: H) -> &mut Route {
        self.add(Kind::CatchAll, None, handler)
    }

    fn add<H: Handler<A>, A>(
        &mut self,
        kind: Kind,
        pattern: Option<&str>,
        handler: H,
    ) -> &mut Route {
        self.routes.push(Route {
            kind,
            pattern: pattern.map(Pattern::new),
            handler: handler::boxed(handler),
            queued: false,
        });
        self.routes.last_mut().expect("the route was just added")
    }

    /// Runs the routes `email` matches, then its fallbacks if it matched none, then the
    /// catch-alls. Returns how many routes matched it.
    pub(crate) async fn receive(&self, email: &InboundEmail) -> laravel::Result<usize> {
        let matched: Vec<_> = self
            .routes
            .iter()
            .enumerate()
            .filter_map(|(index, route)| Some((index, route.captures(email)?)))
            .collect();
        let count = matched.len();
        let fallbacks = self.of_kind(Kind::Fallback).filter(|_| count == 0);

        for (index, params) in matched
            .into_iter()
            .chain(fallbacks)
            .chain(self.of_kind(Kind::CatchAll))
        {
            let route = &self.routes[index];
            tracing::debug!(route = %route, queued = route.queued, "Running a mailbox route");
            if route.queued {
                HandleEmail {
                    route: index,
                    email: email.clone(),
                    params,
                }
                .dispatch()
                .await?;
            } else {
                (route.handler)(email.clone(), params).await?;
            }
        }

        Ok(count)
    }

    /// Runs a queued route's handler, in the worker.
    pub(crate) async fn run(
        &self,
        index: usize,
        email: InboundEmail,
        params: Vec<(String, String)>,
    ) -> laravel::Result<()> {
        let route = self.routes.get(index).ok_or_else(|| {
            laravel::Error::msg(format!(
                "there's no mailbox route {index}: the worker's routes differ from the ones that queued the email"
            ))
        })?;

        (route.handler)(email, params).await
    }

    fn of_kind(&self, kind: Kind) -> impl Iterator<Item = (usize, Vec<(String, String)>)> + '_ {
        self.routes
            .iter()
            .enumerate()
            .filter(move |(_, route)| route.kind == kind)
            .map(|(index, _)| (index, Vec::new()))
    }
}

impl Route {
    /// Runs the handler as a job on the application's queue, so the webhook responds without
    /// waiting for it. The worker needs the same mailbox routes, as they're found by their
    /// position.
    pub fn queued(&mut self) -> &mut Self {
        self.queued = true;
        self
    }

    /// The parameters of the first of the email's addresses, or its subject, that the pattern
    /// matches. Fallbacks and catch-alls match nothing here.
    fn captures(&self, email: &InboundEmail) -> Option<Vec<(String, String)>> {
        let pattern = self.pattern.as_ref()?;
        let addresses = |list: &[crate::Address]| -> Vec<String> {
            list.iter().map(|address| address.email.clone()).collect()
        };
        let subjects = match self.kind {
            Kind::From => addresses(email.from.as_slice()),
            Kind::To => [
                email.recipients.clone(),
                addresses(&email.to),
                addresses(&email.cc),
            ]
            .concat(),
            Kind::Cc => addresses(&email.cc),
            Kind::Subject => email.subject.iter().cloned().collect(),
            Kind::Fallback | Kind::CatchAll => return None,
        };

        subjects
            .iter()
            .find_map(|subject| pattern.captures(subject))
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pattern {
            Some(pattern) => write!(f, "{:?} {}", self.kind, pattern.as_str()),
            None => write!(f, "{:?}", self.kind),
        }
    }
}

impl fmt::Debug for Mailbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.routes.iter().map(ToString::to_string))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::{Address, Params};

    type Log = Arc<Mutex<Vec<String>>>;

    /// A mailbox whose handlers note their name and parameters in the log.
    fn mailbox(routes: impl FnOnce(&mut Mailbox, &dyn Fn(&'static str) -> Note)) -> (Mailbox, Log) {
        let log = Log::default();
        let mut mailbox = Mailbox::default();
        let note = |name: &'static str| Note {
            name,
            log: Arc::clone(&log),
        };
        routes(&mut mailbox, &note);

        (mailbox, log)
    }

    #[derive(Clone)]
    struct Note {
        name: &'static str,
        log: Log,
    }

    impl Note {
        fn handler(
            self,
        ) -> impl Fn(InboundEmail, Params<Vec<String>>) -> std::future::Ready<()> + Send + Sync + 'static
        {
            move |_email, Params(params)| {
                let entry = match params.as_slice() {
                    [] => self.name.to_owned(),
                    params => format!("{} {}", self.name, params.join(",")),
                };
                self.log.lock().unwrap().push(entry);
                std::future::ready(())
            }
        }
    }

    fn email() -> InboundEmail {
        InboundEmail {
            from: Some(Address {
                name: None,
                email: "ada@partner.example".into(),
            }),
            to: vec![Address {
                name: None,
                email: "orders@shop.example".into(),
            }],
            cc: vec![Address {
                name: None,
                email: "charles+billing@shop.example".into(),
            }],
            recipients: vec!["hidden@shop.example".into()],
            subject: Some("Order 1042".into()),
            ..InboundEmail::default()
        }
    }

    async fn receive(mailbox: &Mailbox, log: &Log, email: &InboundEmail) -> (usize, Vec<String>) {
        let count = mailbox.receive(email).await.unwrap();

        (count, std::mem::take(&mut *log.lock().unwrap()))
    }

    #[tokio::test]
    async fn each_kind_of_route_matches_its_part_of_the_email() {
        let (mailbox, log) = mailbox(|mailbox, note| {
            mailbox.from("{user}@partner.example", note("from").handler());
            mailbox.to("orders@shop.example", note("to").handler());
            mailbox.to("{name}@shop.example", note("to-envelope").handler());
            mailbox.cc("{user}+{tag}@shop.example", note("cc").handler());
            mailbox.subject("order {id}", note("subject").handler());
            mailbox.subject("Invoice {id}", note("invoice").handler());
            mailbox.from("bob@example.com", note("bob").handler());
        });

        assert_eq!(
            receive(&mailbox, &log, &email()).await,
            (
                5,
                vec![
                    "from ada".to_owned(),
                    "to".to_owned(),
                    "to-envelope hidden".to_owned(),
                    "cc charles,billing".to_owned(),
                    "subject 1042".to_owned(),
                ]
            )
        );
    }

    #[tokio::test]
    async fn to_routes_match_the_envelope_recipients() {
        let (mailbox, log) = mailbox(|mailbox, note| {
            mailbox.to("hidden@shop.example", note("hidden").handler());
        });

        assert_eq!(
            receive(&mailbox, &log, &email()).await,
            (1, vec!["hidden".to_owned()])
        );
    }

    #[tokio::test]
    async fn a_forwarded_email_takes_its_envelope_recipient_then_to_then_cc() {
        let (mailbox, log) = mailbox(|mailbox, note| {
            mailbox.to("{slug}@{domain}", note("family").handler());
        });
        let address = |email: &str| Address {
            name: None,
            email: email.into(),
        };
        // Gmail's auto-forward keeps the headers and changes only the envelope.
        let mut forwarded = InboundEmail {
            to: vec![address("parent@gmail.com")],
            cc: vec![address("grandma@example.org")],
            recipients: vec!["smith@housebell.app".into()],
            ..InboundEmail::default()
        };

        assert_eq!(
            receive(&mailbox, &log, &forwarded).await,
            (1, vec!["family smith,housebell.app".to_owned()])
        );

        forwarded.recipients.clear();
        assert_eq!(
            receive(&mailbox, &log, &forwarded).await.1,
            ["family parent,gmail.com"]
        );

        forwarded.to.clear();
        assert_eq!(
            receive(&mailbox, &log, &forwarded).await.1,
            ["family grandma,example.org"]
        );
    }

    #[tokio::test]
    async fn fallbacks_run_only_when_nothing_matched_and_catch_alls_always_run() {
        let (mailbox, log) = mailbox(|mailbox, note| {
            mailbox.catch_all(note("catch-all").handler());
            mailbox.fallback(note("fallback").handler());
            mailbox.subject("Order {id}", note("subject").handler());
        });

        assert_eq!(
            receive(&mailbox, &log, &email()).await,
            (1, vec!["subject 1042".to_owned(), "catch-all".to_owned()])
        );

        let unrelated = InboundEmail {
            subject: Some("Hello".into()),
            ..InboundEmail::default()
        };
        assert_eq!(
            receive(&mailbox, &log, &unrelated).await,
            (0, vec!["fallback".to_owned(), "catch-all".to_owned()])
        );
    }

    #[tokio::test]
    async fn a_failing_handler_stops_the_routes_after_it() {
        let (mut mailbox, log) = mailbox(|mailbox, note| {
            mailbox.subject("Order {id}", note("first").handler());
        });
        mailbox.subject(
            "Order {id}",
            async |_: InboundEmail, Params(id): Params<u64>| {
                Err::<(), _>(laravel::Error::msg(format!("order {id} is locked")))
            },
        );
        let last = Note {
            name: "last",
            log: Arc::clone(&log),
        };
        mailbox.catch_all(last.handler());

        let error = mailbox.receive(&email()).await.unwrap_err();
        assert_eq!(error.to_string(), "order 1042 is locked");
        assert_eq!(*log.lock().unwrap(), ["first 1042"]);
    }

    #[tokio::test]
    async fn parameters_that_do_not_fit_the_handler_fail_it() {
        let mut mailbox = Mailbox::default();
        mailbox.subject("Order {id}", async |_: InboundEmail, _: Params<bool>| {});

        let error = mailbox.receive(&email()).await.unwrap_err();
        assert!(
            error.to_string().contains("`1042` doesn't parse"),
            "{error}"
        );
    }

    #[test]
    fn routes_describe_themselves() {
        let mut mailbox = Mailbox::default();
        mailbox.to("{user}@shop.example", async |_: InboundEmail| {});
        mailbox.fallback(async |_: InboundEmail| {}).queued();

        assert_eq!(
            format!("{mailbox:?}"),
            r#"["To {user}@shop.example", "Fallback"]"#
        );
    }
}
