// A Cloudflare Email Routing Worker that posts each email to laravel-mailbox's `cloudflare`
// webhook, raw, with its envelope, signed with the secret it shares with the application. See
// "Cloudflare Email Routing" in the crate's README.

/** How long the application may take to answer, in milliseconds. */
const TIMEOUT = 30_000;

/**
 * The answers that refuse the email itself, and the reason the sender's bounce gives. Any other
 * answer, or none, is a temporary failure that the sender's server retries. A wrong secret, URL
 * or host gets a 400, 403 or 404, so mail waits while the setting is fixed, rather than bouncing.
 */
const BOUNCED = { 413: "Message too large", 422: "Message refused" };

export default {
	async email(message, env) {
		if (!env.WEBHOOK_URL || !env.MAILBOX_CLOUDFLARE_SECRET) {
			throw new Error("Set the WEBHOOK_URL variable and the MAILBOX_CLOUDFLARE_SECRET secret.");
		}
		const response = await post(message, env);
		if (response.ok) {
			return;
		}
		if (BOUNCED[response.status]) {
			// A permanent SMTP failure, so the sender gets a bounce.
			message.setReject(BOUNCED[response.status]);
			return;
		}
		// Cloudflare answers the sender's server with a temporary failure, and it retries later.
		throw new Error(`The webhook answered ${response.status}.`);
	},
};

/**
 * Posts the raw message. The signature covers the body and goes in a header, which fetch sends
 * before the body, so the message is read whole first: up to 25 MiB, Email Routing's limit.
 */
async function post(message, env) {
	const body = await new Response(message.raw).arrayBuffer();
	const timestamp = Math.floor(Date.now() / 1000).toString();
	const id = crypto.randomUUID();
	const from = encodeURIComponent(message.from);
	const to = encodeURIComponent(message.to);
	const digest = hex(await crypto.subtle.digest("SHA-256", body));
	const key = await crypto.subtle.importKey(
		"raw",
		new TextEncoder().encode(env.MAILBOX_CLOUDFLARE_SECRET),
		{ name: "HMAC", hash: "SHA-256" },
		false,
		["sign"],
	);
	const signed = new TextEncoder().encode([timestamp, id, from, to, digest].join("\n"));

	return fetch(env.WEBHOOK_URL, {
		method: "POST",
		headers: {
			"content-type": "message/rfc822",
			"x-mailbox-timestamp": timestamp,
			"x-mailbox-id": id,
			"x-mailbox-from": from,
			"x-mailbox-to": to,
			"x-mailbox-signature": hex(await crypto.subtle.sign("HMAC", key, signed)),
		},
		body,
		// A redirect would turn the post into a GET, so it's a failure the sender retries.
		redirect: "manual",
		signal: AbortSignal.timeout(TIMEOUT),
	});
}

function hex(buffer) {
	return Array.from(new Uint8Array(buffer), (byte) => byte.toString(16).padStart(2, "0")).join("");
}
