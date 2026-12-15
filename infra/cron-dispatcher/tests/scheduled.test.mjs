import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import worker from "../src/index.ts";

const config = JSON.parse(readFileSync(new URL("../wrangler.jsonc", import.meta.url), "utf8"));
const env = { GH_TOKEN: "offline-test-token", DISPATCH_SECRET: "test-dispatch-secret" };

test("Cloudflare schedules cover Monday through Friday without numeric weekday ambiguity", () => {
  assert.equal(config.triggers.crons.length, 4);
  for (const cron of config.triggers.crons) {
    // Cloudflare uses 1=Sunday; 1-5 would skip Friday and include Sunday.
    assert.equal(cron.split(/\s+/)[4], "MON-FRI");
  }
  assert.deepEqual(config.triggers.crons.map((cron) => cron.split(" ").slice(0, 2).join(" ")),
    ["50 10", "25 11", "5 0", "17 12"]);
});

for (const cron of config.triggers.crons) {
  test(`configured scheduled event ${cron} dispatches the correct workflow inputs`, async (t) => {
    const calls = [];
    t.mock.method(console, "log", () => {});
    t.mock.method(globalThis, "fetch", async (url, options) => {
      assert.equal(url, "https://api.github.com/repos/zynthium/future-meta/actions/workflows/update-fee-data.yml/dispatches");
      assert.equal(options.method, "POST");
      calls.push(JSON.parse(options.body));
      return new Response(null, { status: 204 });
    });
    await worker.scheduled({ cron, scheduledTime: Date.parse("2026-12-04T12:17:00Z") }, env, {});
    const health = cron.startsWith("17 12 ");
    assert.deepEqual(calls, [health ? { ref: "main", inputs: { health_only: true } } : { ref: "main" }]);
  });
}

test("public status reports the exact deployed schedule without making requests", async (t) => {
  t.mock.method(globalThis, "fetch", () => { throw new Error("unexpected network request"); });
  const response = await worker.fetch(new Request("https://dispatcher.test/status"), env, {});
  assert.equal(response.status, 200);
  const status = await response.json();
  assert.deepEqual(status.crons.map((cron) => cron.split(" (")[0]), config.triggers.crons);
  assert.equal(status.configured_ref, "main");
  assert.equal("has_token" in status, false);
});

test("HTTP dispatch fails closed when DISPATCH_SECRET is missing or empty", async (t) => {
  t.mock.method(globalThis, "fetch", () => { throw new Error("unexpected network request"); });
  for (const secret of [undefined, "", "   "]) {
    const res = await worker.fetch(
      new Request("https://dispatcher.test/dispatch", {
        method: "POST",
        headers: { Authorization: "Bearer anything" },
      }),
      { GH_TOKEN: "offline-test-token", DISPATCH_SECRET: secret },
      {}
    );
    assert.equal(res.status, 500);
  }
});

test("HTTP dispatch rejects non-POST methods with 405", async (t) => {
  t.mock.method(globalThis, "fetch", () => { throw new Error("unexpected network request"); });
  for (const path of ["/dispatch", "/trigger"]) {
    const res = await worker.fetch(
      new Request(`https://dispatcher.test${path}`, {
        method: "GET",
        headers: { Authorization: `Bearer ${env.DISPATCH_SECRET}` },
      }),
      env,
      {}
    );
    assert.equal(res.status, 405);
    assert.equal(res.headers.get("allow"), "POST");
  }
});

test("HTTP dispatch forbids query secrets and enforces Bearer authentication", async (t) => {
  t.mock.method(globalThis, "fetch", () => { throw new Error("unexpected network request"); });
  const queryRes = await worker.fetch(
    new Request(`https://dispatcher.test/dispatch?secret=${env.DISPATCH_SECRET}`, {
      method: "POST",
      headers: { Authorization: `Bearer ${env.DISPATCH_SECRET}` },
    }),
    env,
    {}
  );
  assert.equal(queryRes.status, 400);

  for (const headers of [
    {},
    { Authorization: "Basic dGVzdA==" },
    { Authorization: "Bearer " },
    { Authorization: "Bearer wrong-secret" },
    { Authorization: "Bearer test-dispatch-secret-extra" },
  ]) {
    const res = await worker.fetch(
      new Request("https://dispatcher.test/dispatch", { method: "POST", headers }),
      env,
      {}
    );
    assert.equal(res.status, 401);
  }
});

test("HTTP dispatch forwards only whitelisted inputs and rejects privileged or invalid ones", async (t) => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(url, "https://api.github.com/repos/zynthium/future-meta/actions/workflows/update-fee-data.yml/dispatches");
    assert.equal(options.method, "POST");
    calls.push(JSON.parse(options.body));
    return new Response(null, { status: 204 });
  });

  const authHeaders = { Authorization: `Bearer ${env.DISPATCH_SECRET}` };

  const emptyRes = await worker.fetch(
    new Request("https://dispatcher.test/dispatch", { method: "POST", headers: authHeaders }),
    env,
    {}
  );
  assert.equal(emptyRes.status, 200);

  const smokeRes = await worker.fetch(
    new Request("https://dispatcher.test/dispatch?smoke=true", { method: "POST", headers: authHeaders }),
    env,
    {}
  );
  assert.equal(smokeRes.status, 200);

  const healthRes = await worker.fetch(
    new Request("https://dispatcher.test/trigger", {
      method: "POST",
      headers: { ...authHeaders, "Content-Type": "application/json" },
      body: JSON.stringify({ inputs: { health_only: true } }),
    }),
    env,
    {}
  );
  assert.equal(healthRes.status, 200);

  assert.deepEqual(calls, [
    { ref: "main" },
    { ref: "main", inputs: { offline_smoke: true } },
    { ref: "main", inputs: { health_only: true } },
  ]);

  for (const privileged of [{ force_retry: true }, { republish_current: true }]) {
    const res = await worker.fetch(
      new Request("https://dispatcher.test/dispatch", {
        method: "POST",
        headers: { ...authHeaders, "Content-Type": "application/json" },
        body: JSON.stringify({ inputs: privileged }),
      }),
      env,
      {}
    );
    assert.equal(res.status, 403);
  }

  for (const [body, suffix] of [
    ["{not-json", ""],
    ["[]", ""],
    [JSON.stringify({ inputs: ["offline_smoke"] }), ""],
    [JSON.stringify({ inputs: { unknown_flag: true } }), ""],
    [JSON.stringify({ inputs: { health_only: "true" } }), ""],
    [JSON.stringify({ inputs: { offline_smoke: true, health_only: true } }), ""],
    [JSON.stringify({ inputs: { health_only: true } }), "?smoke=true"],
  ]) {
    const res = await worker.fetch(
      new Request(`https://dispatcher.test/dispatch${suffix}`, {
        method: "POST",
        headers: { ...authHeaders, "Content-Type": "application/json" },
        body,
      }),
      env,
      {}
    );
    assert.equal(res.status, 400);
  }

  assert.equal(calls.length, 3);
});
