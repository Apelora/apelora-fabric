import { useEffect, useRef, useState } from "react";

import { ApiRequestError, startOidcSignIn, type SignInOptions } from "@apelora/api-client";

import { useBackend } from "../../features/applications/backend";
import { client, messageOf } from "../../features/deploy/api";
import { navigate, paths } from "../../features/router";
import { useModal } from "../chrome/useModal";

type Provider = SignInOptions["providers"][number];

/**
 * Connects the Studio to a control plane: with the organization's identity provider when the
 * control plane offers one, with a username and password for a local account or a directory, or
 * with an access token. The token is kept only for this browser tab. When the session ended under an
 * open page, it asks for a new sign-in and leaves the page as it is.
 */
export function ConnectDialog({ onClose }: { onClose: () => void }) {
  const { connect, backend, who, signedOut, ended, disconnect } = useBackend();
  const signedIn = backend.kind === "api" && !ended;
  const [options, setOptions] = useState<SignInOptions | null>(null);
  const [showToken, setShowToken] = useState(false);
  const [token, setToken] = useState("");
  const [username, setUsername] = useState(ended ? (who ?? "") : "");
  const [password, setPassword] = useState("");
  /** The code asked for after the password, for an account with two-step sign-in; null: not asked. */
  const [code, setCode] = useState<string | null>(null);
  const codeInput = useRef<HTMLInputElement>(null);
  const [account, setAccount] = useState("");
  const [busy, setBusy] = useState(false);
  const [opening, setOpening] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const tokenInput = useRef<HTMLInputElement>(null);
  const userInput = useRef<HTMLInputElement>(null);
  const passwordInput = useRef<HTMLInputElement>(null);

  const modal = useModal(onClose, { escape: !ended });
  useEffect(() => {
    if (signedIn) return;
    // Without the options a token still works: the control plane decides.
    client.get("sign_in_options").then(setOptions, () => setOptions({ providers: [], apiTokens: true, localAccounts: false, directories: [] }));
  }, [signedIn]);
  useEffect(() => { if (showToken) tokenInput.current?.focus(); }, [showToken]);

  const providers = options?.providers ?? [];
  const accounts: { id: string; label: string; directory?: string }[] = [
    ...(options?.localAccounts ? [{ id: "local", label: "Apelora account" }] : []),
    ...(options?.directories ?? []).map((d) => ({ id: d.id, label: d.name, directory: d.id })),
  ];
  const chosen = accounts.find((a) => a.id === account) ?? accounts[0];
  const tokenFirst = providers.length === 0 && accounts.length === 0;
  const tokenOpen = options !== null && (tokenFirst || showToken);

  const startOidc = async (p: Provider) => {
    setOpening(p.issuer);
    setError(null);
    const here = `${window.location.pathname}${window.location.search}${window.location.hash}`;
    try { await startOidcSignIn(p, `${window.location.origin}/`, here); } catch (e) { setError(messageOf(e)); setOpening(null); }
  };
  const submitToken = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!token.trim()) { setError("Paste an access token first."); tokenInput.current?.focus(); return; }
    setBusy(true);
    setError(null);
    try { await connect(token); onClose(); } catch (err) { setError(messageOf(err)); setBusy(false); }
  };
  const submitPassword = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!username.trim()) { setError("Enter your username."); userInput.current?.focus(); return; }
    if (!password) { setError("Enter your password."); passwordInput.current?.focus(); return; }
    if (code !== null && !code.trim()) { setError("Enter the code from your authenticator app."); codeInput.current?.focus(); return; }
    setBusy(true);
    setError(null);
    try {
      const r = await client.request("sign_in_with_password", {
        body: { username: username.trim(), password, ...(chosen?.directory ? { directory: chosen.directory } : {}), ...(code !== null ? { code: code.trim() } : {}) },
      });
      await connect(r.token);
      onClose();
    } catch (err) {
      const why = err instanceof ApiRequestError ? err.code : "";
      if (why === "second_factor_required") { setCode(""); setBusy(false); return; }
      setError(messageOf(err));
      if (why === "invalid_code") { setCode(""); setBusy(false); codeInput.current?.focus(); return; }
      setCode(null);
      setPassword("");
      setBusy(false);
      passwordInput.current?.focus();
    }
  };

  return (
    <dialog {...modal} className="modal modal-open" aria-labelledby="connect-title" data-testid="connect-dialog">
      <div className="modal-box flex max-w-md flex-col gap-3">
        <h3 id="connect-title" className="text-base font-semibold">{signedIn ? "Your account" : ended ? "Your session has ended" : signedOut ? "Sign in to Apelora" : "Connect to a control plane"}</h3>
        {signedIn ? (
          <>
            <p className="text-sm text-base-content/80">Signed in as <strong>{who}</strong>. Applications, drafts and status come from this Apelora installation.</p>
            <div className="modal-action mt-0">
              <button type="button" className="btn btn-sm" onClick={() => { disconnect(); onClose(); }} data-testid="disconnect">Sign out</button>
              <button type="button" className="btn btn-sm btn-primary" onClick={onClose}>Close</button>
            </div>
          </>
        ) : (
          <>
            <p className="text-sm text-base-content/80">{ended ? (providers.length ? "Sign in again. You come back to this page." : "Sign in again. This page stays as you left it.") : signedOut ? "Until you sign in, applications are kept in this browser only and cannot be deployed." : "Without a control plane, applications are kept in this browser and cannot be started or stopped."}</p>
            {!options && <div className="skeleton h-8 w-48" data-testid="connect-loading" />}
            {providers.length > 0 && (
              <div className="flex flex-wrap gap-2" role="group" aria-label="Sign in with your organization">
                {providers.map((p, i) => (
                  <button
                    key={p.issuer} type="button" data-testid="connect-oidc"
                    className={`btn btn-sm ${i === 0 ? "btn-primary" : "btn-outline"}`}
                    disabled={opening !== null} aria-busy={opening === p.issuer || undefined}
                    onClick={() => void startOidc(p)}
                  >
                    {opening === p.issuer && <span className="loading loading-spinner loading-xs" aria-hidden="true" />}
                    {providers.length === 1 ? `Continue with ${p.label}` : p.label}
                  </button>
                ))}
              </div>
            )}
            {accounts.length > 0 && (
              <form className="flex flex-col gap-2" noValidate onSubmit={(e) => void submitPassword(e)} data-testid="connect-password-form">
                {providers.length > 0 && accounts.length === 1 && !chosen?.directory && <p className="text-xs text-base-content/60">Or with your Apelora account:</p>}
                {accounts.length === 1 && chosen?.directory && <p className="text-xs text-base-content/60">Username and password from {chosen.label}.</p>}
                {accounts.length > 1 && (
                  <label className="flex flex-col gap-1 text-sm">
                    <span>Sign in with</span>
                    <select className="select select-sm w-full" value={chosen?.id ?? ""} onChange={(e) => setAccount(e.target.value)} data-testid="connect-account">
                      {accounts.map((a) => <option key={a.id} value={a.id}>{a.label}</option>)}
                    </select>
                  </label>
                )}
                <label className="flex flex-col gap-1 text-sm">
                  <span>Username</span>
                  <input ref={userInput} type="text" name="username" className="input input-sm w-full" autoComplete="username" autoCapitalize="none" spellCheck={false} value={username} onChange={(e) => setUsername(e.target.value)} data-testid="connect-username" autoFocus={providers.length === 0 && !ended} />
                </label>
                <label className="flex flex-col gap-1 text-sm">
                  <span>Password</span>
                  <input ref={passwordInput} type="password" name="password" className="input input-sm w-full" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} data-testid="connect-password" autoFocus={ended && providers.length === 0} />
                </label>
                {code !== null && (
                  <label className="flex flex-col gap-1 text-sm">
                    <span>Code from your authenticator app</span>
                    <input ref={codeInput} type="text" autoComplete="one-time-code" autoCapitalize="none" spellCheck={false} autoFocus className="input input-sm w-full font-mono" value={code} onChange={(e) => setCode(e.target.value)} data-testid="connect-code" />
                    <span className="text-xs text-base-content/60">Or one of your recovery codes.</span>
                  </label>
                )}
                <button type="submit" className={`btn btn-sm self-end max-sm:min-h-11 ${providers.length === 0 ? "btn-primary" : "btn-outline"}`} disabled={busy} aria-busy={busy || undefined} data-testid="connect-password-submit">
                  {busy && <span className="loading loading-spinner loading-xs" aria-hidden="true" />}
                  Sign in
                </button>
              </form>
            )}
            {!tokenFirst && options?.apiTokens && !showToken && (
              <button type="button" className="link link-hover self-start text-sm max-sm:min-h-11 text-base-content/70" onClick={() => setShowToken(true)} data-testid="connect-use-token">Use an access token instead</button>
            )}
            {tokenOpen && (
              <form id="connect-token-form" className="flex flex-col gap-1 text-sm" noValidate onSubmit={(e) => void submitToken(e)}>
                <label className="flex flex-col gap-1">
                  <span>Access token</span>
                  <input ref={tokenInput} type="password" className="input input-sm w-full font-mono" autoComplete="off" spellCheck={false} value={token} onChange={(e) => setToken(e.target.value)} data-testid="connect-token" autoFocus={tokenFirst} />
                </label>
                <span className="text-xs text-base-content/60">An API token or an identity-provider access token. It stays in this tab only.</span>
              </form>
            )}
            {error && <p role="alert" className="text-sm text-error" data-testid="connect-error">{error}</p>}
            <div className="modal-action mt-0">
              {ended
                ? <button type="button" className="btn btn-sm max-sm:min-h-11" onClick={() => { disconnect(); navigate(paths.applications()); }} data-testid="connect-stay-out">Stay signed out</button>
                : <button type="button" className="btn btn-sm max-sm:min-h-11" onClick={onClose}>Cancel</button>}
              {tokenOpen && (
                <button type="submit" form="connect-token-form" className={`btn btn-sm ${tokenFirst ? "btn-primary" : "btn-outline"}`} disabled={busy} data-testid="connect-submit">{busy ? "Connecting…" : ended ? "Sign in" : "Connect"}</button>
              )}
            </div>
          </>
        )}
      </div>
      <div className="modal-backdrop" onClick={ended ? undefined : onClose} />
    </dialog>
  );
}
