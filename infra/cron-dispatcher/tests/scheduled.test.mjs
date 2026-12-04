import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import worker from "../src/index.ts";

const config = JSON.parse(readFileSync(new URL("../wrangler.jsonc", import.meta.url), "utf8"));
const env = { GH_TOKEN: "offline-test-token" };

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
});
