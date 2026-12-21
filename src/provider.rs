use std::fmt;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::http::middleware::{LimitBody, LimitUploads};

use crate::http::webhook::{MAX_BODY, webhook};
use crate::{Mailbox, MailboxConfig};

#[cfg(feature = "database")]
laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers the mailbox routes, and the webhook route `POST {MAILBOX_PATH}/{driver}` outside
/// the `web` group, so it has no session and no CSRF check.
///
/// Register it in `src/app.rs` with your mailbox routes:
///
/// ```
/// use laravel::Application;
/// use laravel_mailbox::{InboundEmail, Mailbox, MailboxServiceProvider};
///
/// fn mailboxes(mailbox: &mut Mailbox) {
///     mailbox.to("support@example.com", support);
/// }
///
/// async fn support(email: InboundEmail) {}
///
/// let app = Application::configure().with_providers(|providers| {
///     providers.add(MailboxServiceProvider::new(mailboxes));
/// });
/// # let _ = app;
/// ```
///
/// With the `database` feature, it also registers the `mailbox_inbound_emails` migration and
/// `mailbox:clean`, which it schedules daily when `MAILBOX_STORE` is on.
#[derive(Clone, Default)]
pub struct MailboxServiceProvider {
    mailbox: Mailbox,
    routes: Option<Routes>,
}

/// Routes that run once the config is final, from [`MailboxServiceProvider::with_config`].
type Routes = Arc<dyn Fn(&mut Mailbox, &Config) + Send + Sync>;

impl MailboxServiceProvider {
    pub fn new(routes: impl FnOnce(&mut Mailbox)) -> Self {
        let mut mailbox = Mailbox::default();
        routes(&mut mailbox);

        Self {
            mailbox,
            routes: None,
        }
    }

    /// Registers routes that read the application's final config, as `with_routing` does, such
    /// as an address on a domain your own config section holds:
    ///
    /// ```
    /// use laravel::Application;
    /// use laravel_mailbox::{InboundEmail, MailboxServiceProvider, Params};
    ///
    /// struct Family {
    ///     domain: String,
    /// }
    ///
    /// async fn family(email: InboundEmail, Params(slug): Params<String>) {}
    ///
    /// let app = Application::configure()
    ///     .with_config(|config, env| {
    ///         config.set(Family { domain: env.get("FAMILY_DOMAIN").unwrap_or_default() });
    ///     })
    ///     .with_providers(|providers| {
    ///         providers.add(MailboxServiceProvider::with_config(|mailbox, config| {
    ///             let domain = &config.section::<Family>().domain;
    ///             mailbox.to(&format!("{{slug}}@{domain}"), family);
    ///         }));
    ///     });
    /// # let _ = app;
    /// ```
    pub fn with_config(routes: impl Fn(&mut Mailbox, &Config) + Send + Sync + 'static) -> Self {
        Self {
            mailbox: Mailbox::default(),
            routes: Some(Arc::new(routes)),
        }
    }
}

impl fmt::Debug for MailboxServiceProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailboxServiceProvider")
            .field("mailbox", &self.mailbox)
            .finish_non_exhaustive()
    }
}

impl ServiceProvider for MailboxServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        let mut mailbox = self.mailbox.clone();
        if let Some(routes) = &self.routes {
            routes(&mut mailbox, app.config());
        }
        app.instance(mailbox);

        let config = app.config().section::<MailboxConfig>().clone();
        let path = config.path.trim_end_matches('/').to_owned();
        app.routing().routes(move |route| {
            route
                .prefix(&path)
                .middleware(LimitBody::bytes(MAX_BODY))
                .middleware(LimitUploads::bytes(MAX_BODY))
                .group(|route| {
                    route.post("/{driver}/{token?}", webhook);
                });
        });

        #[cfg(feature = "database")]
        {
            app.migrations().add(migrations());
            if config.store {
                app.schedule().command("mailbox:clean").daily();
            }
        }
    }
}
