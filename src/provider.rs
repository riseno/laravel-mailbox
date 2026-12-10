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
#[derive(Debug, Clone, Default)]
pub struct MailboxServiceProvider {
    mailbox: Mailbox,
}

impl MailboxServiceProvider {
    pub fn new(routes: impl FnOnce(&mut Mailbox)) -> Self {
        let mut mailbox = Mailbox::default();
        routes(&mut mailbox);

        Self { mailbox }
    }
}

impl ServiceProvider for MailboxServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.instance(self.mailbox.clone());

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
