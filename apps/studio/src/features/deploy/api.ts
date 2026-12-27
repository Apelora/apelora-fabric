import { createClient } from "@apelora/api-client";

/** The last token was refused and there is no new one: nothing that needs one is sent. A page left
 * open would otherwise go on asking, and the control plane counts each refusal against everybody
 * at the same network address. */
let refused = false;
let onEnd: () => void = () => undefined;
/** Calls `f` when the control plane no longer accepts the token this tab uses. */
export const whenSessionEnds = (f: () => void) => { onEnd = f; };

/** The API token lives only in this browser tab (sessionStorage), never in localStorage. */
const TOKEN_KEY = "apelora.apiToken";
export const readToken = (): string | null => { try { return sessionStorage.getItem(TOKEN_KEY); } catch { return null; } };
export const writeToken = (t: string | null) => { if (t) refused = false; try { if (t) sessionStorage.setItem(TOKEN_KEY, t); else sessionStorage.removeItem(TOKEN_KEY); } catch { /* storage unavailable */ } };

/** The Studio reaches only the Apelora API (proxied at `/api` by the dev server). */
export const client = createClient({
  token: readToken,
  signedOut: () => refused,
  // An answer to a request sent before a new sign-in says nothing about the new token.
  onRefused: (t) => { if (t !== readToken()) return; writeToken(null); refused = true; onEnd(); },
});

export const messageOf = (e: unknown): string => (e instanceof Error ? e.message : String(e));
