export interface Env {
  GH_TOKEN: string;
  DISPATCH_SECRET?: string;
  GITHUB_REPO?: string;
  GITHUB_WORKFLOW?: string;
  GITHUB_REF?: string;
}

export default {
  async scheduled(event: ScheduledEvent, env: Env, ctx: ExecutionContext): Promise<void> {
    const cron = event.cron;
    const scheduledTime = new Date(event.scheduledTime).toISOString();
    console.log(`[Cron Triggered] cron="${cron}" scheduledTime="${scheduledTime}"`);

    const inputs = cron === "17 12 * * MON-FRI" ? { health_only: true } : undefined;
    const result = await dispatchWorkflow(env, {
      reason: `Cloudflare Cron Trigger: ${cron}`,
      inputs,
    });

    if (!result.success) {
      console.error(`[Cron Dispatch Failed] ${JSON.stringify(result)}`);
    } else {
      console.log(`[Cron Dispatch Succeeded] HTTP ${result.status}`);
    }
  },

  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);

    if (url.pathname === "/" || url.pathname === "/status") {
      return new Response(
        JSON.stringify(
          {
            service: "future-meta-cron-dispatcher",
            status: "running",
            utc_time: new Date().toISOString(),
            configured_repo: env.GITHUB_REPO || "zynthium/future-meta",
            configured_workflow: env.GITHUB_WORKFLOW || "update-fee-data.yml",
            configured_ref: env.GITHUB_REF || "main",
            crons: [
              "50 10 * * MON-FRI (18:50 Asia/Shanghai)",
              "25 11 * * MON-FRI (19:25 Asia/Shanghai)",
              "5 0 * * MON-FRI (08:05 Asia/Shanghai)",
              "17 12 * * MON-FRI (20:17 Asia/Shanghai)",
            ],
          },
          null,
          2
        ),
        {
          headers: { "Content-Type": "application/json; charset=utf-8" },
        }
      );
    }

    if (url.pathname === "/dispatch" || url.pathname === "/trigger") {
      if (request.method !== "POST") {
        return jsonResponse({ error: "Method not allowed; use POST" }, 405, {
          Allow: "POST",
        });
      }

      const secret = env.DISPATCH_SECRET?.trim();
      if (!secret) {
        return jsonResponse(
          { error: "Worker misconfigured: DISPATCH_SECRET is required" },
          500
        );
      }

      if (url.searchParams.has("secret")) {
        return jsonResponse(
          { error: "Query secret is forbidden; pass Authorization: Bearer header" },
          400
        );
      }

      const authHeader = request.headers.get("authorization");
      const providedToken =
        authHeader !== null && authHeader.startsWith("Bearer ")
          ? authHeader.slice("Bearer ".length)
          : null;
      if (
        providedToken === null ||
        providedToken.length === 0 ||
        !(await timingSafeEqualStrings(providedToken, secret))
      ) {
        return jsonResponse({ error: "Unauthorized" }, 401);
      }

      const parsed = await parseDispatchInputs(
        request,
        url.searchParams.get("smoke") === "true"
      );
      if ("error" in parsed) {
        return jsonResponse({ error: parsed.error }, parsed.status);
      }

      const reason = (url.searchParams.get("reason") || "Manual HTTP trigger").slice(0, 120);
      const result = await dispatchWorkflow(env, { reason, inputs: parsed.inputs });

      return jsonResponse(result, result.success ? 200 : 502);
    }

    return new Response(JSON.stringify({ error: "Not found" }), {
      status: 404,
      headers: { "Content-Type": "application/json" },
    });
  },
};

const ALLOWED_HTTP_INPUTS = new Set(["offline_smoke", "health_only"]);
const PRIVILEGED_HTTP_INPUTS = new Set(["force_retry", "republish_current"]);

function jsonResponse(
  body: unknown,
  status = 200,
  extraHeaders?: Record<string, string>
): Response {
  return new Response(JSON.stringify(body, null, 2), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      ...extraHeaders,
    },
  });
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

async function timingSafeEqualStrings(a: string, b: string): Promise<boolean> {
  const encoder = new TextEncoder();
  const [hashA, hashB] = await Promise.all([
    crypto.subtle.digest("SHA-256", encoder.encode(a)),
    crypto.subtle.digest("SHA-256", encoder.encode(b)),
  ]);
  const bytesA = new Uint8Array(hashA);
  const bytesB = new Uint8Array(hashB);
  const subtle = crypto.subtle as SubtleCrypto & {
    timingSafeEqual?: (
      left: ArrayBufferView | ArrayBuffer,
      right: ArrayBufferView | ArrayBuffer
    ) => boolean;
  };
  if (typeof subtle.timingSafeEqual === "function") {
    return subtle.timingSafeEqual(bytesA, bytesB);
  }
  let diff = 0;
  for (let i = 0; i < bytesA.length; i++) {
    diff |= bytesA[i] ^ bytesB[i];
  }
  return diff === 0;
}

async function parseDispatchInputs(
  request: Request,
  isSmoke: boolean
): Promise<{ inputs?: Record<string, unknown> } | { error: string; status: number }> {
  const rawBody = (await request.text()).trim();
  let body: Record<string, unknown> | undefined;
  if (rawBody) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(rawBody);
    } catch {
      return { error: "Request body must be valid JSON", status: 400 };
    }
    if (!isPlainObject(parsed)) {
      return { error: "Request body must be a JSON object", status: 400 };
    }
    body = parsed;
  }

  if (body !== undefined && body.inputs !== undefined) {
    if (!isPlainObject(body.inputs)) {
      return { error: "inputs must be a JSON object", status: 400 };
    }
    const rawInputs = body.inputs;
    const keys = Object.keys(rawInputs);
    if (isSmoke && keys.length > 0) {
      return { error: "Cannot combine smoke=true with body.inputs", status: 400 };
    }
    for (const key of keys) {
      if (PRIVILEGED_HTTP_INPUTS.has(key)) {
        return {
          error: "Privileged workflow input is not allowed via HTTP",
          status: 403,
        };
      }
      if (!ALLOWED_HTTP_INPUTS.has(key)) {
        return { error: `Unsupported workflow input: ${key}`, status: 400 };
      }
      if (typeof rawInputs[key] !== "boolean") {
        return { error: `Workflow input ${key} must be a boolean`, status: 400 };
      }
    }
    if (rawInputs.offline_smoke === true && rawInputs.health_only === true) {
      return {
        error: "offline_smoke and health_only are mutually exclusive",
        status: 400,
      };
    }
    const validated: Record<string, boolean> = {};
    for (const key of keys) {
      if (rawInputs[key] === true) {
        validated[key] = true;
      }
    }
    if (isSmoke) {
      return { inputs: { offline_smoke: true } };
    }
    return Object.keys(validated).length > 0 ? { inputs: validated } : {};
  }

  return isSmoke ? { inputs: { offline_smoke: true } } : {};
}

async function dispatchWorkflow(
  env: Env,
  options: { reason: string; inputs?: Record<string, unknown> }
): Promise<{ success: boolean; status: number; message: string; details?: unknown }> {
  const repo = env.GITHUB_REPO || "zynthium/future-meta";
  const workflow = env.GITHUB_WORKFLOW || "update-fee-data.yml";
  const ref = env.GITHUB_REF || "main";
  const token = env.GH_TOKEN;

  if (!token) {
    return {
      success: false,
      status: 500,
      message: "Worker missing GH_TOKEN secret",
    };
  }

  const endpoint = `https://api.github.com/repos/${repo}/actions/workflows/${workflow}/dispatches`;
  const payload: Record<string, unknown> = { ref };
  if (options.inputs && Object.keys(options.inputs).length > 0) {
    payload.inputs = options.inputs;
  }

  try {
    const res = await fetch(endpoint, {
      method: "POST",
      headers: {
        Accept: "application/vnd.github+json",
        Authorization: `Bearer ${token}`,
        "User-Agent": "future-meta-cron-dispatcher",
        "X-GitHub-Api-Version": "2022-11-28",
      },
      body: JSON.stringify(payload),
    });

    if (res.status === 204) {
      return {
        success: true,
        status: 204,
        message: `Successfully dispatched ${workflow} on ${ref} (${options.reason})`,
      };
    }

    const text = await res.text();
    let details: unknown = text;
    try {
      details = JSON.parse(text);
    } catch {
      // raw text
    }

    return {
      success: false,
      status: res.status,
      message: `GitHub API returned ${res.status}`,
      details,
    };
  } catch (err: unknown) {
    const errMsg = err instanceof Error ? err.message : String(err);
    return {
      success: false,
      status: 500,
      message: `Network error calling GitHub API: ${errMsg}`,
    };
  }
}
