import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import worker, { createGitHubAppJwt } from "../src/index.ts";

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

const rsaPair = generateKeyPairSync("rsa", { modulusLength: 2048 });
const pkcs1Pem = rsaPair.privateKey.export({ type: "pkcs1", format: "pem" }).toString();
const pkcs8Pem = rsaPair.privateKey.export({ type: "pkcs8", format: "pem" }).toString();
const spkiDer = rsaPair.publicKey.export({ type: "spki", format: "der" });

function decodeBase64Url(segment) {
  const padded = segment.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (segment.length % 4)) % 4);
  return Buffer.from(padded, "base64");
}

for (const [label, pem] of [
  ["PKCS#1 PEM (GitHub default download)", pkcs1Pem],
  ["PKCS#8 PEM", pkcs8Pem],
  ["PKCS#1 PEM with literal \\n escapes", pkcs1Pem.replace(/\n/g, "\\n")],
]) {
  test(`createGitHubAppJwt signs verifiable RS256 JWT from ${label}`, async () => {
    const fixedNow = Date.parse("2026-12-29T10:50:00Z");
    const jwt = await createGitHubAppJwt("123456", pem, fixedNow);
    const parts = jwt.split(".");
    assert.equal(parts.length, 3);

    const header = JSON.parse(decodeBase64Url(parts[0]).toString("utf8"));
    const payload = JSON.parse(decodeBase64Url(parts[1]).toString("utf8"));
    assert.deepEqual(header, { alg: "RS256", typ: "JWT" });
    assert.deepEqual(payload, {
      iat: Math.floor(fixedNow / 1000) - 60,
      exp: Math.floor(fixedNow / 1000) + 300,
      iss: "123456",
    });

    const verifyKey = await crypto.subtle.importKey(
      "spki",
      spkiDer,
      { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
      false,
      ["verify"]
    );
    const ok = await crypto.subtle.verify(
      "RSASSA-PKCS1-v1_5",
      verifyKey,
      decodeBase64Url(parts[2]),
      new TextEncoder().encode(`${parts[0]}.${parts[1]}`)
    );
    assert.equal(ok, true);
  });
}

test("GitHub App auth mints repo-scoped actions-only token and dispatches workflow", async (t) => {
  const calls = [];
  t.mock.method(console, "log", () => {});
  t.mock.method(globalThis, "fetch", async (url, options) => {
    calls.push({ url, method: options.method, headers: options.headers, body: JSON.parse(options.body) });
    if (url === "https://api.github.com/app/installations/987654/access_tokens") {
      return new Response(JSON.stringify({ token: "ghs_short_lived_token" }), { status: 201 });
    }
    if (url === "https://api.github.com/repos/zynthium/future-meta/actions/workflows/update-fee-data.yml/dispatches") {
      return new Response(null, { status: 204 });
    }
    throw new Error(`Unexpected URL: ${url}`);
  });

  const appEnv = {
    GH_APP_ID: "123456",
    GH_APP_INSTALLATION_ID: "987654",
    GH_APP_PRIVATE_KEY: pkcs1Pem,
    DISPATCH_SECRET: "test-dispatch-secret",
  };
  await worker.scheduled({ cron: "50 10 * * MON-FRI", scheduledTime: Date.parse("2026-12-29T10:50:00Z") }, appEnv, {});

  assert.equal(calls.length, 2);
  assert.equal(calls[0].url, "https://api.github.com/app/installations/987654/access_tokens");
  assert.equal(calls[0].headers.Authorization.startsWith("Bearer "), true);
  assert.equal(calls[0].headers.Authorization.slice("Bearer ".length).split(".").length, 3);
  assert.deepEqual(calls[0].body, {
    repositories: ["future-meta"],
    permissions: { actions: "write" },
  });
  assert.equal(calls[1].headers.Authorization, "Bearer ghs_short_lived_token");
  assert.deepEqual(calls[1].body, { ref: "main" });
});

test("partial or malformed GitHub App config fails closed without falling back to GH_TOKEN", async (t) => {
  t.mock.method(globalThis, "fetch", () => { throw new Error("unexpected network request"); });
  const authHeaders = { Authorization: `Bearer ${env.DISPATCH_SECRET}` };

  for (const badEnv of [
    { ...env, GH_APP_ID: "123456" },
    { ...env, GH_APP_ID: "123456", GH_APP_INSTALLATION_ID: "987654" },
    { ...env, GH_APP_ID: "abc", GH_APP_INSTALLATION_ID: "987654", GH_APP_PRIVATE_KEY: pkcs1Pem },
    { ...env, GH_APP_ID: "123456", GH_APP_INSTALLATION_ID: "../evil", GH_APP_PRIVATE_KEY: pkcs1Pem },
    { ...env, GH_APP_ID: "123456", GH_APP_INSTALLATION_ID: "987654", GH_APP_PRIVATE_KEY: "not-a-pem" },
  ]) {
    const res = await worker.fetch(
      new Request("https://dispatcher.test/dispatch", { method: "POST", headers: authHeaders }),
      badEnv,
      {}
    );
    assert.equal(res.status, 502);
    const body = await res.json();
    assert.equal(body.success, false);
    assert.equal(body.status, 500);
  }
});

test("GitHub App token exchange failure aborts before workflow dispatch", async (t) => {
  const urls = [];
  t.mock.method(globalThis, "fetch", async (url) => {
    urls.push(url);
    return new Response(JSON.stringify({ message: "Bad credentials" }), { status: 401 });
  });

  const res = await worker.fetch(
    new Request("https://dispatcher.test/dispatch", {
      method: "POST",
      headers: { Authorization: `Bearer ${env.DISPATCH_SECRET}` },
    }),
    {
      GH_APP_ID: "123456",
      GH_APP_INSTALLATION_ID: "987654",
      GH_APP_PRIVATE_KEY: pkcs1Pem,
      DISPATCH_SECRET: env.DISPATCH_SECRET,
    },
    {}
  );
  assert.equal(res.status, 502);
  const body = await res.json();
  assert.equal(body.success, false);
  assert.equal(body.status, 401);
  assert.deepEqual(urls, ["https://api.github.com/app/installations/987654/access_tokens"]);
});
