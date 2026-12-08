use laravel::container::Inject;
use laravel::queue::{Queueable, job};

use crate::{InboundEmail, Mailbox};

/// The job that runs a [`queued`](crate::Route::queued) mailbox route in the queue worker. A test
/// can look for it with `queue::fake().assert_pushed_where::<HandleEmail>(..)`.
#[derive(Queueable)]
pub struct HandleEmail {
    /// The route's position in the mailbox.
    pub route: usize,
    pub email: InboundEmail,
    /// The route's parameters, by name, in the pattern's order.
    pub params: Vec<(String, String)>,
}

#[job(name = "mailbox.handle")]
impl HandleEmail {
    async fn handle(self, mailbox: Inject<Mailbox>) -> laravel::Result<()> {
        mailbox.run(self.route, self.email, self.params).await
    }
}
