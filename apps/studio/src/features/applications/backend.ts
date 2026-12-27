import { completeOidcSignIn } from "@apelora/api-client";
import { create } from "zustand";

import { client, messageOf, readToken, whenSessionEnds, writeToken } from "../deploy/api";
import { log } from "../../log";
import { navigate, paths } from "../router";
import { createApiBackend } from "./apiBackend";
import { createLocalBackend } from "./localBackend";
import type { AppBackend } from "./model";

interface BackendState {
  status: "detecting" | "ready";
  backend: AppBackend;
  /** Why this browser's own storage is used instead of a control plane (shown to the person). */
  reason: string | null;
  who: string | null;
  /** A control plane answers, but nobody is signed in to it here: signing in is what is missing. */
  signedOut: boolean;
  /** The session ended while a page was open: the page stays, and signing in again goes on with it. */
  ended: boolean;
  /** Where the control plane's inventory comes from (`mock` or `incus`), once signed in; null when unknown. */
  provider: string | null;
  /** Whether this person may create applications somewhere; the server decides each request. */
  mayCreate: boolean;
  detect: () => Promise<void>;
  /** Signs in with an API or OIDC access token (kept only for this browser tab) and switches to the control plane. */
  connect: (token: string) => Promise<void>;
  disconnect: () => void;
}

// Back from the identity provider (?code&state): the code can be exchanged once, and effects may
// run twice (StrictMode), so the page load shares one exchange.
let oidcReturn: ReturnType<typeof completeOidcSignIn> | null = null;
const finishOidcSignIn = () => (oidcReturn ??= completeOidcSignIn(new URL(window.location.href)));
// The token the provider issued on this page load, so a refusal of it is explained as such.
let providerToken: string | null = null;

const local = createLocalBackend();
const api = createApiBackend();

/**
 * Which backend holds the applications. The control plane is used when a token is present and
 * the control plane answers; otherwise applications live in this browser and say so.
 */
export const useBackend = create<BackendState>((set, get) => ({
  status: "detecting",
  backend: local,
  reason: null,
  who: null,
  signedOut: false,
  ended: false,
  provider: null,
  mayCreate: true,
  detect: async () => {
    if (new URL(window.location.href).searchParams.has("state")) {
      try {
        const r = await finishOidcSignIn();
        if (r) { writeToken(r.token); providerToken = r.token; }
        navigate(r?.returnTo || window.location.pathname, { replace: true });
        if (window.location.search) window.history.replaceState(null, "", window.location.pathname + window.location.hash);
      } catch (e) {
        window.history.replaceState(null, "", window.location.pathname);
        log("error", "sign-in from the identity provider failed", { message: messageOf(e) });
        set({ status: "ready", backend: local, mayCreate: true, who: null, signedOut: true, reason: messageOf(e) });
        return;
      }
    }
    if (get().ended && !readToken()) return;
    if (!readToken()) {
      let reachable = true;
      try { await client.get("health"); } catch { reachable = false; }
      set({ status: "ready", backend: local, mayCreate: true, who: null, signedOut: reachable, reason: reachable ? "Not signed in. Sign in to see your organization's applications and to deploy." : "No control plane is reachable." });
      return;
    }
    const token = readToken();
    try {
      const me = await client.get("whoami");
      // Somebody else signed in: what is open belongs to the person before.
      if (get().ended && get().who !== me.name) { window.location.assign(paths.applications()); return; }
      // The pages say "Mock · …" while the control plane shows mock data; an older one that does not answer leaves it unknown.
      const provider = await client.get("health").then((h) => h.provider, () => null);
      // An answer without a list of rights says nothing about them: the server decides then.
      const rights = (me.capabilities as string[] | undefined) ?? [];
      set({ status: "ready", backend: api, who: me.name, signedOut: false, ended: false, reason: null, provider, mayCreate: !rights.length || rights.includes("application.create") });
    } catch (e) {
      const unauth = e instanceof Error && "status" in e && (e as { status: number }).status === 401;
      if (unauth) writeToken(null);
      else log("error", "control plane unreachable", { message: messageOf(e) });
      if (get().ended) { writeToken(null); set({ reason: messageOf(e) }); return; }
      set({
        status: "ready", backend: local, mayCreate: true, who: null, signedOut: unauth,
        reason: unauth
          ? token !== null && token === providerToken ? `You signed in, but Apelora did not accept the identity provider's token: ${messageOf(e)}` : "The saved sign-in was not accepted."
          : "The control plane could not be reached.",
      });
    }
  },
  connect: async (token) => {
    writeToken(token.trim());
    await get().detect();
    if (get().backend.kind !== "api" || get().ended) {
      writeToken(null);
      throw new Error(get().reason ?? "Could not sign in.");
    }
  },
  disconnect: () => {
    // Ends an Apelora session on the server (the request takes the token before it is forgotten
    // here); other credentials are untouched there. The tab forgets the token either way.
    void client.request("sign_out", {}).catch(() => undefined);
    writeToken(null);
    set({ backend: local, mayCreate: true, who: null, signedOut: true, ended: false, reason: "Signed out.", status: "ready" });
  },
}));

whenSessionEnds(() => {
  const { backend, status, ended } = useBackend.getState();
  if (backend.kind === "api" && status === "ready" && !ended) useBackend.setState({ ended: true });
});
