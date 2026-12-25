import { useCallback, useEffect, useId, useRef, useState } from "react";

import { ApiRequestError, type SecondFactorSecret, type SecondFactorStatus, type WhoAmI } from "@apelora/api-client";

import { QrCode } from "../components/QrCode";
import { ErrorPanel, FormDialog, Notice } from "../components/ui";
import { client, messageOf } from "../lib/api";
import { fmtTime } from "../lib/identity";

type Step = { at: "loading" } | { at: "failed"; message: string } | { at: "off" } | { at: "scan"; secret: SecondFactorSecret } | { at: "codes"; codes: string[] } | { at: "on"; status: SecondFactorStatus } | { at: "removed" };
type Field = "password" | "code";

/** The app's secret in groups of four, for people who type it. */
const grouped = (s: string) => s.replace(/(.{4})(?=.)/g, "$1 ");

/**
 * Says why changes are refused when the person's roles need a second factor this sign-in did not
 * have (`whoami.mfaNeeded`), and offers to set one up where that is the way. The dialog closes
 * before `onChanged`, so the recovery codes stay until the person is done with them.
 */
export function SecondFactorNeeded({ needed, onAuth, onChanged }: { needed: WhoAmI["mfaNeeded"]; onAuth: (m: string) => void; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  if (!needed) return null;
  if (needed === "sign-in") {
    return (
      <Notice tone="warn" title="Sign in with a second factor to make changes" testId="mfa-needed">
        This sign-in had none that Apelora can see. Sign in another way, or ask another administrator.
      </Notice>
    );
  }
  return (
    <>
      <Notice tone="warn" title="Set up two-step sign-in to make changes" testId="mfa-needed">
        <p>Changes to servers, sign-in and access need a code from your phone as well as your password.</p>
        <button type="button" className="btn btn-sm btn-outline mt-2" onClick={() => setOpen(true)} data-testid="mfa-needed-set-up">Set up two-step sign-in</button>
      </Notice>
      <SecondFactorDialog open={open} onAuth={onAuth} onClose={() => { setOpen(false); onChanged(); }} />
    </>
  );
}

/**
 * Two-step sign-in for the signed-in person's local account: set it up with an authenticator app,
 * keep the recovery codes, or turn it off. The password, the secret and the codes exist only while
 * the dialog is open.
 */
export function SecondFactorDialog({ open, onClose, onAuth }: { open: boolean; onClose: () => void; onAuth: (m: string) => void }) {
  const [step, setStep] = useState<Step>({ at: "loading" });
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [fieldError, setFieldError] = useState<{ field: Field; message: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState<"yes" | "no" | null>(null);
  const inputs = { password: useRef<HTMLInputElement>(null), code: useRef<HTMLInputElement>(null) };
  const heading = useRef<HTMLHeadingElement>(null);
  const id = useId();

  const go = (next: Step) => { setStep(next); setCode(""); setFieldError(null); setError(null); setCopied(null); };

  const load = useCallback(() => {
    setStep({ at: "loading" });
    client.get("second_factor").then(
      (s) => setStep(s.enabled ? { at: "on", status: s } : { at: "off" }),
      (e: unknown) => (e instanceof ApiRequestError && e.unauthenticated ? onAuth(e.message) : setStep({ at: "failed", message: messageOf(e) })),
    );
  }, [onAuth]);

  useEffect(() => {
    // Opened or closed: nothing typed or shown before stays.
    setPassword(""); setCode(""); setFieldError(null); setError(null); setCopied(null); setBusy(false);
    if (open) load(); else setStep({ at: "loading" });
  }, [open, load]);

  // The focus follows the step, never the typing.
  const at = step.at;
  const { password: passwordInput, code: codeInput } = inputs;
  useEffect(() => {
    if (at === "off" || at === "on") passwordInput.current?.focus();
    else if (at === "scan") codeInput.current?.focus();
    else if (at === "codes" || at === "removed") heading.current?.focus();
  }, [at, passwordInput, codeInput]);

  const fail = (field: Field, message: string) => { setFieldError({ field, message }); inputs[field].current?.focus(); };

  const run = async (needs: Field[], call: () => Promise<Step>) => {
    setError(null);
    if (needs.includes("password") && !password) return fail("password", "Enter your password.");
    if (needs.includes("code") && !code.trim()) return fail("code", "Enter the code from your app.");
    setFieldError(null);
    setBusy(true);
    try {
      const next = await call();
      if (next.at !== "scan") setPassword("");
      go(next);
    } catch (e) {
      if (e instanceof ApiRequestError && e.unauthenticated) { onAuth(e.message); return; }
      if (e instanceof ApiRequestError && e.code === "wrong_password") fail("password", e.message);
      else if (e instanceof ApiRequestError && e.code === "wrong_code") { setCode(""); fail("code", e.message); }
      else setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };

  const start = () => run(["password"], async () => ({ at: "scan", secret: await client.request("start_second_factor", { body: { password } }) }));
  const confirm = () => run(["code"], async () => ({ at: "codes", codes: (await client.request("confirm_second_factor", { body: { password, code } })).recoveryCodes }));
  const remove = () => run(["password", "code"], async () => { await client.request("remove_second_factor", { body: { password, code } }); return { at: "removed" }; });

  const input = (field: Field, label: string, help?: string) => {
    const message = fieldError?.field === field ? fieldError.message : undefined;
    return (
      <div className="flex flex-col gap-1 text-sm">
        <label htmlFor={`${id}-${field}`}>{label}</label>
        <input
          id={`${id}-${field}`} ref={inputs[field]} type={field === "password" ? "password" : "text"}
          autoComplete={field === "password" ? "current-password" : "one-time-code"} autoCapitalize="none" spellCheck={false}
          inputMode={field === "code" && at === "scan" ? "numeric" : undefined}
          className={`input input-sm w-full ${field === "code" ? "font-mono" : ""} ${message ? "input-error" : ""}`}
          aria-invalid={!!message || undefined} aria-describedby={message || help ? `${id}-${field}-help` : undefined}
          value={field === "password" ? password : code}
          onChange={(e) => { (field === "password" ? setPassword : setCode)(e.target.value); setFieldError(null); }}
          data-testid={`second-factor-${field}`}
        />
        {(message || help) && <span id={`${id}-${field}-help`} className={`text-xs ${message ? "text-error" : "text-base-content/60"}`} data-testid={`second-factor-${field}-help`}>{message ?? help}</span>}
      </div>
    );
  };

  const actions = (submit: string, cancel = "Cancel", danger = false) => (
    <>
      {error && <Notice tone="error" testId="second-factor-error">{error}</Notice>}
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>{cancel}</button>
        <button type="submit" className={`btn btn-sm ${danger ? "btn-outline btn-error" : "btn-primary"}`} disabled={busy} aria-busy={busy || undefined} data-testid="second-factor-submit">
          {busy && <span className="loading loading-spinner loading-xs" aria-hidden="true" />}
          {submit}
        </button>
      </div>
    </>
  );
  const form = (submit: () => Promise<void>) => ({ className: "flex flex-col gap-4", noValidate: true, onSubmit: (e: React.FormEvent) => { e.preventDefault(); void submit(); } });

  const copy = (codes: string[]) => void navigator.clipboard.writeText(codes.join("\n")).then(() => setCopied("yes"), () => setCopied("no"));

  return (
    <FormDialog open={open} title="Two-step sign-in" onClose={onClose} testId="second-factor-dialog">
      {step.at === "loading" && open && <div className="flex flex-col gap-2" aria-busy="true"><span className="sr-only">Loading…</span><div className="skeleton h-4 w-64" /><div className="skeleton h-8 w-full" /></div>}
      {step.at === "failed" && <ErrorPanel message={step.message} onRetry={load} testId="second-factor-failed" />}

      {step.at === "off" && (
        <form {...form(start)}>
          <p className="text-sm">Sign in with your password and a code from an app on your phone. A stolen password is then not enough. Any authenticator app works.</p>
          {input("password", "Your password")}
          {actions("Set up")}
        </form>
      )}

      {step.at === "scan" && (
        <form {...form(confirm)}>
          <p className="text-sm">Scan this with your authenticator app. Then enter the six digits it shows.</p>
          <div className="flex flex-wrap items-center gap-4">
            <QrCode text={step.secret.uri} label="QR code for your authenticator app" />
            <div className="flex min-w-0 flex-1 basis-40 flex-col gap-1 text-sm">
              <span className="text-base-content/70">No camera? Type this key into the app:</span>
              <code className="font-mono text-xs break-words select-all" data-testid="second-factor-key">{grouped(step.secret.secret)}</code>
            </div>
          </div>
          {input("code", "Six-digit code")}
          {actions("Turn on")}
        </form>
      )}

      {step.at === "codes" && (
        <div className="flex flex-col gap-4">
          <div className="flex flex-col gap-1">
            <h3 ref={heading} tabIndex={-1} className="font-semibold outline-none">Two-step sign-in is on. Save your recovery codes</h3>
            <p className="text-sm">Each code signs you in once if you lose your phone. You see them only now. Keep them in your password manager or on paper, not on that phone.</p>
          </div>
          <ul className="grid grid-cols-1 gap-x-6 gap-y-1 rounded-box border border-base-300 px-4 py-3 font-mono text-sm sm:grid-cols-2" data-testid="recovery-codes">
            {step.codes.map((c) => <li key={c} className="select-all">{c}</li>)}
          </ul>
          {copied === "no" && <Notice tone="error">Your browser did not allow copying. Select the codes and copy them yourself.</Notice>}
          <div className="modal-action mt-0">
            <button type="button" className="btn btn-sm btn-outline" onClick={() => copy(step.codes)} data-testid="recovery-copy">{copied === "yes" ? "Copied" : "Copy codes"}</button>
            <button type="button" className="btn btn-sm btn-primary" onClick={onClose} data-testid="recovery-done">I saved them</button>
          </div>
        </div>
      )}

      {step.at === "on" && (
        <form {...form(remove)}>
          <p className="text-sm" data-testid="second-factor-on">
            On since {fmtTime(step.status.since ?? "")}. {step.status.recoveryCodes === 1 ? "1 recovery code is" : `${step.status.recoveryCodes} recovery codes are`} left.
          </p>
          <p className="text-sm">To use a new phone or get new recovery codes, turn it off here and set it up again.</p>
          {input("password", "Your password")}
          {input("code", "Code from your app", "Or one of your recovery codes.")}
          {actions("Turn off", "Close", true)}
        </form>
      )}

      {step.at === "removed" && (
        <div className="flex flex-col gap-4">
          <h3 ref={heading} tabIndex={-1} className="font-semibold outline-none" data-testid="second-factor-removed">Two-step sign-in is off</h3>
          <p className="text-sm">Your password alone signs you in again. Remove the old entry from your app.</p>
          <div className="modal-action mt-0">
            <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Close</button>
            <button type="button" className="btn btn-sm btn-primary" onClick={() => go({ at: "off" })} data-testid="second-factor-again">Set up again</button>
          </div>
        </div>
      )}
    </FormDialog>
  );
}
