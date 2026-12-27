// SPDX-License-Identifier: AGPL-3.0-only
// Typed client for the Apelora control plane (`/api/v1`). Types and routes come from
// generated.ts, which is generated from the control plane's OpenAPI document.
import { operations, type Bodies, type ErrorBody, type Responses } from "./generated";

export * from "./generated";
export * from "./oidc";

export type Operation = keyof Responses;

/** A non-2xx response, carrying the API's stable error code. */
export class ApiRequestError extends Error {
  readonly status: number;
  readonly code: string;
  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = "ApiRequestError";
    this.status = status;
    this.code = code;
  }
  /** The caller has no valid token (401). */
  get unauthenticated() {
    return this.status === 401;
  }
}

export type ClientOptions = {
  /** Prefix for API paths; "" uses the page's origin (the dev servers proxy `/api`). */
  baseUrl?: string;
  /** Returns the API token to send, if any. Read on every request. */
  token?: () => string | null;
  /** The API did not accept the token of a request: the session behind it has ended. */
  onRefused?: (token: string, message: string) => void;
  /** While true, a request that needs a token and has none fails here and is not sent. */
  signedOut?: () => boolean;
  fetch?: typeof globalThis.fetch;
};

type Params<K extends Operation> = { [P in (typeof operations)[K]["params"][number]]: string };

/** Options for one request. `params` fills the path template; `body` is sent as JSON, a file as it is. */
export type RequestOptions<K extends Operation> = ([keyof Params<K>] extends [never] ? { params?: undefined } : { params: Params<K> }) &
  ([Bodies[K]] extends [never] ? { body?: undefined } : { body: Bodies[K] }) & {
    /** Sent as `Idempotency-Key`: repeating a request with the same key returns the first result. */
    idempotencyKey?: string;
    /** Sent as `Apelora-Approval`: the approval another person granted for a protected action. */
    approvalId?: string;
    /** Query string parameters (the OpenAPI document lists them per route); `undefined` values are left out. */
    query?: Query;
    /** Stops the request. */
    signal?: AbortSignal;
  };

export type Query = Record<string, string | number | boolean | undefined>;

/** `?a=1&b=x` for the defined values, or "" when there are none. */
export function queryString(query: Query | undefined): string {
  const search = new URLSearchParams();
  for (const [k, v] of Object.entries(query ?? {})) if (v !== undefined) search.set(k, String(v));
  const text = search.toString();
  return text ? `?${text}` : "";
}

/** Operations that need no path parameters and no body. */
type Simple = { [K in Operation]: [keyof Params<K>] extends [never] ? ([Bodies[K]] extends [never] ? K : never) : never }[Operation];

export function createClient({ baseUrl = "", token, onRefused, signedOut, fetch: doFetch = globalThis.fetch.bind(globalThis) }: ClientOptions = {}) {
  async function request<K extends Operation>(op: K, options: RequestOptions<K>): Promise<Responses[K]> {
    const { method, path, public: open } = operations[op];
    const params = (options.params ?? {}) as Record<string, string>;
    const url = path.replace(/\{(\w+)\}/g, (_, name: string) => {
      const value = params[name];
      if (value === undefined) throw new Error(`${op}: missing path parameter ${name}`);
      return encodeURIComponent(value);
    });
    const t = open ? null : (token?.() ?? null);
    if (!open && !t && signedOut?.()) throw new ApiRequestError(401, "unauthenticated", "Your session has ended. Sign in again.");
    const headers: Record<string, string> = { accept: "application/json" };
    if (t) headers.authorization = `Bearer ${t}`;
    if (options.idempotencyKey) headers["idempotency-key"] = options.idempotencyKey;
    if (options.approvalId) headers["apelora-approval"] = options.approvalId;
    const file = options.body instanceof Blob;
    if (options.body !== undefined) headers["content-type"] = file ? "application/octet-stream" : "application/json";
    let res: Response;
    try {
      res = await doFetch(baseUrl + url + queryString(options.query), { method, headers, signal: options.signal, body: options.body === undefined ? undefined : file ? (options.body as Blob) : JSON.stringify(options.body) });
    } catch (e) {
      throw new ApiRequestError(0, "network_error", e instanceof Error ? e.message : String(e));
    }
    if (res.status === 204) return null as Responses[K];
    // Text answers (the metrics exposition, audit exports as CSV or JSON lines) are returned as they are.
    const type = res.headers.get("content-type") ?? "";
    if (res.ok && (type.startsWith("text/") || type.startsWith("application/x-ndjson"))) return (await res.text()) as Responses[K];
    // Files to save (the support bundle) are returned as a Blob.
    if (res.ok && /^application\/(x-tar|zip|octet-stream)\b/.test(type)) {
      return (await res.blob().catch((e: unknown) => { throw new ApiRequestError(0, "network_error", `the file did not arrive whole: ${e instanceof Error ? e.message : String(e)}`); })) as Responses[K];
    }
    const body = (await res.json().catch(() => null)) as Responses[K] | ErrorBody | null;
    if (!res.ok || body === null) {
      const err = (body as ErrorBody | null)?.error;
      if (t && res.status === 401 && (err?.code === "unauthenticated" || err?.code === "invalid_token")) onRefused?.(t, err.message);
      throw new ApiRequestError(res.status, err?.code ?? "http_error", err?.message ?? `HTTP ${res.status}`);
    }
    return body as Responses[K];
  }

  return {
    request,
    /** Shorthand for operations without path parameters or a body. */
    get<K extends Simple>(op: K): Promise<Responses[K]> {
      return request(op, {} as RequestOptions<K>);
    },
  };
}

export type ApiClient = ReturnType<typeof createClient>;

const FINAL_JOB_STATES = new Set(["succeeded", "failed", "cancelled"]);

/**
 * Follows a queued job until it is final, reporting every poll. The worker retries with
 * backoff, so a job can stay pending for a while; this stops watching (not the job) after
 * `timeoutMs` and returns the last state seen.
 */
export async function followJob(
  client: ApiClient,
  id: string,
  onUpdate: (job: Responses["job"]) => void,
  { timeoutMs = 15 * 60_000, intervalMs = 1000 }: { timeoutMs?: number; intervalMs?: number } = {},
): Promise<Responses["job"]> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const job = await client.request("job", { params: { id } });
    onUpdate(job);
    if (FINAL_JOB_STATES.has(job.status) || Date.now() > deadline) return job;
    await new Promise((r) => setTimeout(r, intervalMs));
  }
}

/**
 * Follows an application operation (start, stop, a rolling update, …) until it is final,
 * reporting every poll; like [`followJob`], it stops watching after `timeoutMs`.
 */
export async function followOperation(
  client: ApiClient,
  application: string,
  id: string,
  onUpdate: (op: Responses["application_operation"]) => void,
  { timeoutMs = 30 * 60_000, intervalMs = 1500 }: { timeoutMs?: number; intervalMs?: number } = {},
): Promise<Responses["application_operation"]> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const op = await client.request("application_operation", { params: { name: application, id } });
    onUpdate(op);
    if (FINAL_JOB_STATES.has(op.state) || Date.now() > deadline) return op;
    await new Promise((r) => setTimeout(r, intervalMs));
  }
}

/** A random key, so a retried click never queues the same change twice. */
export const newIdempotencyKey = (): string =>
  globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(16).slice(2)}`;
