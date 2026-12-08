//! The mailbox routes inside an application: a built email sent through them with `receive`,
//! handlers that take services and config sections, and a route that runs on the queue.

use std::sync::Mutex;

use laravel::config::Section;
use laravel::container::Inject;
use laravel::queue;
use laravel::testing::prelude::*;
use laravel_mailbox::{
    Address, HandleEmail, InboundEmail, Mailbox, MailboxConfig, MailboxServiceProvider, Params,
};

#[derive(Default)]
struct Inbox(Mutex<Vec<String>>);

impl Inbox {
    fn note(&self, entry: String) {
        self.0.lock().unwrap().push(entry);
    }
}

fn mailboxes(mailbox: &mut Mailbox) {
    mailbox.subject("Order {id}", order).queued();
    mailbox.to("{user}+{tag}@shop.example", tagged);
    mailbox.catch_all(async |email: InboundEmail, inbox: Inject<Inbox>| {
        inbox.note(format!("audit {}", email.subject.unwrap_or_default()));
    });
}

async fn order(
    email: InboundEmail,
    Params(id): Params<u64>,
    inbox: Inject<Inbox>,
    config: Section<MailboxConfig>,
) -> laravel::Result<()> {
    inbox.note(format!(
        "order {id} from {} via {}",
        email.from.unwrap().email,
        config.path
    ));

    Ok(())
}

async fn tagged(
    _email: InboundEmail,
    Params((user, tag)): Params<(String, String)>,
    inbox: Inject<Inbox>,
) {
    inbox.note(format!("tagged {user} {tag}"));
}

fn create() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(MailboxServiceProvider::new(mailboxes));
        })
        .with_services(|app| {
            app.instance(Inbox::default());
        })
        .create()
}

fn email() -> InboundEmail {
    InboundEmail {
        from: Some(Address {
            name: Some("Ada Lovelace".into()),
            email: "ada@example.com".into(),
        }),
        to: vec![Address {
            name: None,
            email: "orders+priority@shop.example".into(),
        }],
        subject: Some("Order 1042".into()),
        text: Some("Where is my order?".into()),
        ..InboundEmail::default()
    }
}

async fn inbox(app: &Application) -> Vec<String> {
    std::mem::take(&mut *app.resolve::<Inbox>().await.0.lock().unwrap())
}

#[laravel::test(app = create)]
async fn a_built_email_runs_through_the_routes(app: Application) -> laravel::Result<()> {
    laravel_mailbox::receive(email()).await?;

    assert_eq!(
        inbox(&app).await,
        [
            "order 1042 from ada@example.com via /laravel-mailbox",
            "tagged orders priority",
            "audit Order 1042",
        ]
    );

    Ok(())
}

#[laravel::test(app = create)]
async fn a_queued_route_is_pushed_with_its_email_and_parameters(
    app: Application,
) -> laravel::Result<()> {
    let queue = queue::fake();

    laravel_mailbox::receive(email()).await?;

    queue.assert_pushed_times::<HandleEmail>(1);
    queue.assert_pushed_where::<HandleEmail>(|job| {
        job.email.subject.as_deref() == Some("Order 1042")
            && job.params == [("id".to_owned(), "1042".to_owned())]
            && job.queue() == "default"
    });
    assert_eq!(
        inbox(&app).await,
        ["tagged orders priority", "audit Order 1042"]
    );

    Ok(())
}

#[laravel::test(app = create)]
async fn a_queued_route_runs_in_the_worker(app: Application) {
    app.job(HandleEmail {
        route: 0,
        email: email(),
        params: vec![("id".into(), "7".into())],
    })
    .await
    .assert_succeeded();
    assert_eq!(
        inbox(&app).await,
        ["order 7 from ada@example.com via /laravel-mailbox"]
    );

    app.job(HandleEmail {
        route: 9,
        email: email(),
        params: Vec::new(),
    })
    .await
    .assert_failed();
}
