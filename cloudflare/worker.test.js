import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import worker from "./worker.js";

const env = {
	WEBHOOK_URL: "https://app.example/laravel-mailbox/cloudflare",
	// TEST ONLY.
	MAILBOX_CLOUDFLARE_SECRET: "test-only-cloudflare-secret",
};
const RAW =
	"From: ada@example.com\r\nTo: orders@shop.example\r\nSubject: Hi\r\nMessage-ID: <hi@example.com>\r\n\r\nHello\r\n";
/** The signature that `the_workers_signature_is_accepted` in `src/drivers/cloudflare.rs` checks. */
const SIGNATURE = "507d4abc61fa0a22be115218173d70e29a927b94eecc8f43cfa98f5d1d9fe451";

/** An email as Email Routing hands it to the Worker. */
function message() {
	return {
		from: "ada+news@example.com",
		to: "orders@shop.example",
		raw: new Response(RAW).body,
		rawSize: RAW.length,
		rejected: undefined,
		setReject(reason) {
			this.rejected = reason;
		},
	};
}

let requests;

/** Answers each post with `status`. */
function answer(status) {
	globalThis.fetch = async (url, init) => {
		requests.push({ url, init });
		return new Response(null, { status });
	};
}

beforeEach((t) => {
	requests = [];
	t.mock.method(Date, "now", () => 1_800_000_000_000);
	t.mock.method(crypto, "randomUUID", () => "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b");
});

test("posts the raw message with its envelope, signed", async () => {
	answer(200);
	const email = message();

	await worker.email(email, env);

	assert.equal(requests.length, 1);
	const { url, init } = requests[0];
	assert.equal(url, env.WEBHOOK_URL);
	assert.equal(init.method, "POST");
	assert.equal(init.redirect, "manual");
	assert.deepEqual(init.headers, {
		"content-type": "message/rfc822",
		"x-mailbox-timestamp": "1800000000",
		"x-mailbox-id": "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b",
		"x-mailbox-from": "ada%2Bnews%40example.com",
		"x-mailbox-to": "orders%40shop.example",
		"x-mailbox-signature": SIGNATURE,
	});
	assert.equal(new TextDecoder().decode(init.body), RAW);
	assert.equal(email.rejected, undefined);
});

test("an email the application refuses bounces", async () => {
	for (const [status, reason] of [
		[413, "Message too large"],
		[422, "Message refused"],
	]) {
		answer(status);
		const email = message();

		await worker.email(email, env);

		assert.equal(email.rejected, reason);
	}
});

test("a failure, a wrong setting or no answer is left for the sender to retry", async () => {
	for (const status of [500, 503, 302, 400, 401, 403, 404, 405, 408, 429]) {
		answer(status);
		const email = message();

		await assert.rejects(worker.email(email, env), { message: `The webhook answered ${status}.` });
		assert.equal(email.rejected, undefined);
	}

	globalThis.fetch = async () => {
		throw new DOMException("The operation timed out.", "TimeoutError");
	};
	const email = message();
	await assert.rejects(worker.email(email, env), { name: "TimeoutError" });
	assert.equal(email.rejected, undefined);
});

test("without its settings, the Worker posts nothing and the sender retries", async () => {
	answer(200);

	await assert.rejects(worker.email(message(), { WEBHOOK_URL: env.WEBHOOK_URL }), /MAILBOX_CLOUDFLARE_SECRET/);
	assert.equal(requests.length, 0);
});
