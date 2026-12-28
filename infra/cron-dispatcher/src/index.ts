export interface Env {
  GH_APP_ID?: string;
  GH_APP_INSTALLATION_ID?: string;
  GH_APP_PRIVATE_KEY?: string;
  GH_TOKEN?: string;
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
const DIGITS_ONLY = /^\d+$/;
const PKCS8_VERSION = new Uint8Array([0x02, 0x01, 0x00]);
const RSA_ALGORITHM_IDENTIFIER = new Uint8Array([
  0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
]);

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

function base64UrlEncode(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function base64Decode(encoded: string): Uint8Array<ArrayBuffer> {
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function encodeDerLength(length: number): Uint8Array<ArrayBuffer> {
  if (length < 0x80) {
    return new Uint8Array([length]);
  }
  const octets: number[] = [];
  let remaining = length;
  while (remaining > 0) {
    octets.unshift(remaining & 0xff);
    remaining >>= 8;
  }
  return new Uint8Array([0x80 | octets.length, ...octets]);
}

function concatBytes(...parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const total = parts.reduce((sum, part) => sum + part.length, 0);
  const out = new Uint8Array(total);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

function wrapPkcs1InPkcs8(pkcs1Der: Uint8Array): Uint8Array<ArrayBuffer> {
  const privateKeyOctetString = concatBytes(
    new Uint8Array([0x04]),
    encodeDerLength(pkcs1Der.length),
    pkcs1Der
  );
  const inner = concatBytes(PKCS8_VERSION, RSA_ALGORITHM_IDENTIFIER, privateKeyOctetString);
  return concatBytes(new Uint8Array([0x30]), encodeDerLength(inner.length), inner);
}

function pemToPkcs8Der(rawPem: string): Uint8Array<ArrayBuffer> {
  const normalized = rawPem.trim().replace(/\\n/g, "\n");
  const pkcs8Match = normalized.match(
    /-----BEGIN PRIVATE KEY-----([\s\S]+?)-----END PRIVATE KEY-----/
  );
  if (pkcs8Match) {
    return base64Decode(pkcs8Match[1].replace(/\s+/g, ""));
  }
  const pkcs1Match = normalized.match(
    /-----BEGIN RSA PRIVATE KEY-----([\s\S]+?)-----END RSA PRIVATE KEY-----/
  );
  if (pkcs1Match) {
    return wrapPkcs1InPkcs8(base64Decode(pkcs1Match[1].replace(/\s+/g, "")));
  }
  throw new Error(
    "GH_APP_PRIVATE_KEY must be a PEM-encoded RSA private key (PKCS#1 or PKCS#8)"
  );
}

export async function createGitHubAppJwt(
  appId: string,
  privateKeyPem: string,
  nowMs = Date.now()
): Promise<string> {
  const encoder = new TextEncoder();
  const pkcs8Der = pemToPkcs8Der(privateKeyPem);
  const key = await crypto.subtle.importKey(
    "pkcs8",
    pkcs8Der,
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const nowSec = Math.floor(nowMs / 1000);
  const header = base64UrlEncode(encoder.encode(JSON.stringify({ alg: "RS256", typ: "JWT" })));
  const payload = base64UrlEncode(
    encoder.encode(
      JSON.stringify({
        iat: nowSec - 60,
        exp: nowSec + 300,
        iss: appId,
      })
    )
  );
  const signingInput = `${header}.${payload}`;
  const signature = new Uint8Array(
    await crypto.subtle.sign("RSASSA-PKCS1-v1_5", key, encoder.encode(signingInput))
  );
  return `${signingInput}.${base64UrlEncode(signature)}`;
}

async function resolveGitHubToken(
  env: Env,
  repo: string
): Promise<{ token: string } | { error: string; status: number; details?: unknown }> {
  const appId = env.GH_APP_ID?.trim() || "";
  const installationId = env.GH_APP_INSTALLATION_ID?.trim() || "";
  const privateKey = env.GH_APP_PRIVATE_KEY?.trim() || "";
  const anyAppField = Boolean(appId || installationId || privateKey);

  if (anyAppField) {
    if (!appId || !installationId || !privateKey) {
      return {
        status: 500,
        error:
          "Worker misconfigured: GH_APP_ID, GH_APP_INSTALLATION_ID, and GH_APP_PRIVATE_KEY must all be set together",
      };
    }
    if (!DIGITS_ONLY.test(appId) || !DIGITS_ONLY.test(installationId)) {
      return {
        status: 500,
        error: "Worker misconfigured: GH_APP_ID and GH_APP_INSTALLATION_ID must be numeric",
      };
    }
    const repoParts = repo.split("/");
    if (repoParts.length !== 2 || !repoParts[0] || !repoParts[1]) {
      return {
        status: 500,
        error: "Worker misconfigured: GITHUB_REPO must use owner/name format",
      };
    }

    let jwt: string;
    try {
      jwt = await createGitHubAppJwt(appId, privateKey);
    } catch (err: unknown) {
      const msg = err instanceof Error ? err.message : String(err);
      return {
        status: 500,
        error: `Failed to sign GitHub App JWT: ${msg}`,
      };
    }

    const tokenUrl = `https://api.github.com/app/installations/${installationId}/access_tokens`;
    try {
      const res = await fetch(tokenUrl, {
        method: "POST",
        headers: {
          Accept: "application/vnd.github+json",
          Authorization: `Bearer ${jwt}`,
          "Content-Type": "application/json",
          "User-Agent": "future-meta-cron-dispatcher",
          "X-GitHub-Api-Version": "2022-11-28",
        },
        body: JSON.stringify({
          repositories: [repoParts[1]],
          permissions: { actions: "write" },
        }),
      });
      const text = await res.text();
      let parsed: unknown = text;
      try {
        parsed = JSON.parse(text);
      } catch {
        // raw text
      }
      if (!res.ok) {
        return {
          status: res.status,
          error: `GitHub App token exchange returned ${res.status}`,
          details: parsed,
        };
      }
      if (!isPlainObject(parsed) || typeof parsed.token !== "string" || !parsed.token) {
        return {
          status: 502,
          error: "GitHub App token exchange returned no installation token",
        };
      }
      return { token: parsed.token };
    } catch (err: unknown) {
      const msg = err instanceof Error ? err.message : String(err);
      return {
        status: 500,
        error: `Network error exchanging GitHub App token: ${msg}`,
      };
    }
  }

  const fallbackToken = env.GH_TOKEN?.trim() || "";
  if (!fallbackToken) {
    return {
      status: 500,
      error:
        "Worker missing GitHub credentials (configure GH_APP_ID/GH_APP_INSTALLATION_ID/GH_APP_PRIVATE_KEY or legacy GH_TOKEN)",
    };
  }
  return { token: fallbackToken };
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

  const resolved = await resolveGitHubToken(env, repo);
  if ("error" in resolved) {
    return {
      success: false,
      status: resolved.status,
      message: resolved.error,
      ...(resolved.details !== undefined ? { details: resolved.details } : {}),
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
        Authorization: `Bearer ${resolved.token}`,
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
