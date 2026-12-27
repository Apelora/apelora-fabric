import { useCallback, useEffect, useRef, useState } from "react";

import { ApiRequestError, createClient, followJob as followJobWith, newIdempotencyKey, type Job } from "@apelora/api-client";

import { log } from "../log";

/** The API token lives only in this browser tab (sessionStorage), never in localStorage. */
const TOKEN_KEY = "apelora.apiToken";
export const readToken = (): string | null => { try { return sessionStorage.getItem(TOKEN_KEY); } catch { return null; } };
export const writeToken = (t: string | null) => { try { if (t) sessionStorage.setItem(TOKEN_KEY, t); else sessionStorage.removeItem(TOKEN_KEY); } catch { /* storage unavailable */ } };

let onEnd: (message: string) => void = () => undefined;
/** Calls `f` when the control plane no longer accepts the token this tab uses, whichever request
 * found out. A counter that hides its errors would otherwise go on asking with that token, and the
 * control plane counts each refusal against everybody at the same network address. */
export const whenSessionEnds = (f: (message: string) => void) => { onEnd = f; };

export const client = createClient({
  token: readToken,
  // An answer to a request sent before a new sign-in says nothing about the new token.
  onRefused: (t, message) => { if (t === readToken()) onEnd(message); },
});

/** `code` is the API's stable error code, when the failure came from the API. */
export type Load<T> = { kind: "loading" } | { kind: "ok"; data: T } | { kind: "error"; message: string; code?: string };

/** The control plane runs without a database (development): the feature cannot work, and retrying does not help.
 * (`store_unavailable` is different: a database that is set but not reachable, where retrying is right.) */
export const needsDatabase = (state: Load<unknown>): boolean => state.kind === "error" && state.code === "database_not_configured";

export const messageOf = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/**
 * Loads `fetcher` on mount and on `reload()`. A 401 calls `onAuth` (the token is missing or no
 * longer valid) so the shell can ask for a new one.
 */
export function useLoad<T>(fetcher: () => Promise<T>, onAuth: (message: string) => void): [Load<T>, () => void] {
  const [state, setState] = useState<Load<T>>({ kind: "loading" });
  const latest = useRef(fetcher);
  latest.current = fetcher;
  const reload = useCallback(() => {
    let current = true;
    latest.current()
      .then((data) => { if (current) setState({ kind: "ok", data }); })
      .catch((e: unknown) => {
        if (!current) return;
        const code = e instanceof ApiRequestError ? e.code : undefined;
        if (e instanceof ApiRequestError && e.unauthenticated) onAuth(e.message);
        else if (code !== "database_not_configured") log("error", "request failed", { message: messageOf(e) });
        setState({ kind: "error", message: messageOf(e), code });
      });
    return () => { current = false; };
  }, [onAuth]);
  useEffect(reload, [reload]);
  return [state, reload];
}

/** Reloads a section when the page's Refresh changes `tick` (one Refresh per page, not one per section). */
export function useRefresh(tick: number, reload: () => void) {
  const seen = useRef(tick);
  useEffect(() => {
    if (tick === seen.current) return;
    seen.current = tick;
    reload();
  }, [tick, reload]);
}

/** Follows a job until it is final (see `followJob` in the API client). */
export const followJob = (id: string, onUpdate: (job: Job) => void) => followJobWith(client, id, onUpdate);

export const idempotencyKey = newIdempotencyKey;
