import { DatabaseBackupsSection } from "./DatabaseBackups";
import { useEffect, useId, useRef, useState } from "react";

import type { SystemInfo, TokenCreated, TokenInfo, TokenList, TokenRoleName, WhoAmI } from "@apelora/api-client";

import { Badge, ConfirmDialog, ErrorPanel, FormDialog, MissingNote, Section, SectionHeader, TableFrame, sentence, useMissing } from "../components/ui";
import { client, messageOf, useLoad } from "../lib/api";
import { holdsPlatform } from "../lib/identity";
import { CertificatesList } from "./Certificates";
import { EffectiveSettingsSection } from "./EffectiveSettings";
import { ImageMirrorsSection } from "./ImageMirrors";
import { ProjectsSection } from "./Projects";
import { LicenceNoticesSection } from "./LicenceNotices";
import { MonitoringSection } from "./Monitoring";
import { SupportBundleSection } from "./SupportBundle";

/**
 * The roles a new API token may hold: the four built-in roles, least reach first. A token holds
 * exactly its role across the whole platform. What each may do is the control plane's own
 * description (`GET /api/v1/identity/roles`); the names are the built-in roles' display names.
 */
const TOKEN_ROLES: { value: TokenRoleName; name: string }[] = [
  { value: "auditor", name: "Auditor" },
  { value: "application-designer", name: "Application Designer" },
  { value: "application-operator", name: "Application Operator" },
  { value: "fabric-administrator", name: "Fabric Administrator" },
];
/**
 * Older roles, which reach further than the built-in role of the same family. Tokens made with
 * them keep them; new ones are made only on the server's command line (the first administrator).
 */
const LEGACY_NAMES: Record<string, string> = { "fabric-admin": "Fabric admin", operator: "Operator", "studio-designer": "Studio designer", auditor: "Auditor" };
// An older control plane answers no `legacy`: every token it made holds an older role.
const isLegacy = (t: TokenInfo) => t.legacy !== false;
const roleName = (t: TokenInfo) => (isLegacy(t) ? LEGACY_NAMES[t.role] : TOKEN_ROLES.find((r) => r.value === t.role)?.name) ?? t.role;
// The API's message as it answers, with a capital first letter unless it starts with an identifier (`token.create_admin …`).
const asSentence = (m: string) => (/^[a-z]+\s/.test(m) ? sentence(m) : m);

const when = (t: string | null | undefined) => (t ? new Date(t).toLocaleDateString() : "—");
const state = (t: TokenInfo) => (t.revokedAt ? "Revoked" : t.expiresAt && Date.parse(t.expiresAt) < Date.now() ? "Expired" : "Active");

function SystemSection({ onAuth }: { onAuth: (m: string) => void }) {
  const [info, reload] = useLoad<SystemInfo>(() => client.get("system"), onAuth);
  return (
    <Section title="System" state={info} testId="system" onRetry={reload}>
      {(s) => {
        // An older control plane does not report Incus here.
        const running = s.incus?.serverVersion;
        const pinned = s.incusPinned.replace(/^v/, "");
        return (
          <>
            <SectionHeader title="System" />
            <dl className="divide-y divide-base-300 rounded-box border border-base-300 text-sm">
              {[
                ["Apelora control plane", `${s.version} · API ${s.apiVersion}`],
                ["Incus running", running ?? (s.incus?.error ? `not reachable: ${s.incus.error}` : "not connected")],
                ["Incus pinned", `${pinned} (${s.incusChannel === "lts" ? `${s.incusSeries} LTS series` : `newest ${s.incusSeries}.x release`})${running && running !== pinned ? ` · running ${running} differs` : ""}`],
                ["Tested with", s.incusTestedRelease ? `Incus ${s.incusTestedRelease}` : "not recorded"],
              ].map(([k, v]) => (
                <div key={k} className="flex flex-col gap-1 px-4 py-3 sm:flex-row sm:justify-between sm:gap-6" data-testid="system-row">
                  <dt className="font-medium">{k}</dt>
                  <dd className="text-base-content/70 sm:max-w-[65%] sm:text-right">{v}</dd>
                </div>
              ))}
            </dl>
            {/* An older control plane may not report certificates. */}
            <div className="mt-6"><CertificatesList certificates={s.certificates ?? []} /></div>
          </>
        );
      }}
    </Section>
  );
}

// Built-in role descriptions do not change while the page is open: kept after the first read, so reopening the dialog does not shift.
let roleDescriptions: Record<string, string> | null = null;

/** What each built-in role may do, from the control plane; null while loading or when the caller may not read roles. */
function useRoleDescriptions() {
  const [about, setAbout] = useState(roleDescriptions);
  useEffect(() => {
    if (roleDescriptions) return;
    let current = true;
    client.get("roles").then(
      (l) => {
        roleDescriptions = Object.fromEntries(l.items.filter((r) => r.builtin).map((r) => [r.key, r.description]));
        if (current) setAbout(roleDescriptions);
      },
      // Reading roles needs role.assign, role.manage or user.view: without them the names stand alone.
      () => undefined,
    );
    return () => { current = false; };
  }, []);
  return about;
}

function CreateTokenForm({ onClose, onCreated }: { onClose: () => void; onCreated: (t: TokenCreated) => void }) {
  const [name, setName] = useState("");
  const [role, setRole] = useState<TokenRoleName>("auditor");
  const [days, setDays] = useState(90);
  const [approvalId, setApprovalId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const about = useRoleDescriptions();
  const id = useId();
  const needsApproval = role === "fabric-administrator";
  const nameRef = useRef<HTMLInputElement>(null);
  const daysRef = useRef<HTMLInputElement>(null);
  const daysBad = !Number.isInteger(days) || days < 1 || days > 365;
  const missing = useMissing([!name.trim() && "Type a name.", daysBad && "Type a whole number of days from 1 to 365."]);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const approval = needsApproval ? approvalId.trim() : "";
      onCreated(await client.request("create_token", { body: { name: name.trim(), role, expiresInDays: days }, approvalId: approval || undefined }));
      onClose();
    } catch (e) {
      // The control plane's own words: an approval still needed, a role beyond yours, a bad name.
      setError(asSentence(messageOf(e)));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="flex flex-col gap-3" noValidate onSubmit={(e) => {
      e.preventDefault();
      if (busy) return;
      if (!missing.check()) { (name.trim() ? daysRef : nameRef).current?.focus(); return; }
      missing.reset();
      void submit();
    }}>
      <p className="text-sm text-base-content/70">API tokens are being retired. For new automation, use a service identity (Identity &amp; Access → Service identities): it takes any role at any scope.</p>
      <label className="flex flex-col gap-1 text-sm">
        <span>Name</span>
        <input ref={nameRef} className="input input-sm w-full" value={name} onChange={(e) => setName(e.target.value)} placeholder="ci-pipeline" maxLength={64} autoComplete="off" data-testid="token-name" />
        <span className="text-xs text-base-content/70">Who or what will use it.</span>
      </label>
      <fieldset className="flex flex-col gap-2 text-sm" data-testid="token-role">
        <legend className="mb-1">Role</legend>
        {TOKEN_ROLES.map((r) => {
          const what = about?.[`builtin:${r.value}`];
          return (
            <label key={r.value} className="flex cursor-pointer items-start gap-3 rounded-box border border-base-300 px-3 py-2 has-checked:border-base-content/40 has-checked:bg-base-200" data-testid="token-role-option">
              <input type="radio" name={`${id}-role`} className="radio radio-sm mt-1" value={r.value} checked={role === r.value} onChange={() => setRole(r.value)} aria-labelledby={`${id}-${r.value}`} aria-describedby={what ? `${id}-${r.value}-what` : undefined} />
              <span className="flex min-w-0 flex-col gap-1">
                <span id={`${id}-${r.value}`} className="font-medium">{r.name}</span>
                {what && <span id={`${id}-${r.value}-what`} className="text-xs text-base-content/70">{what}</span>}
              </span>
            </label>
          );
        })}
      </fieldset>
      {needsApproval && (
        <div className="flex flex-col gap-2 rounded-box border border-warning/50 p-3 text-sm" data-testid="token-approval">
          <p>
            Another person must approve this token first. Under Identity &amp; Access → Policies &amp; approvals →{" "}
            <a className="link" href="#/identity/policies">Approvals</a>, request <code>token.create_admin</code> on <code>token:fabric-admin</code>; once it is approved, enter its id here.
          </p>
          <label className="flex flex-col gap-1">
            <span>Approval id</span>
            <input className="input input-sm w-full font-mono" value={approvalId} onChange={(e) => setApprovalId(e.target.value)} autoComplete="off" spellCheck={false} data-testid="token-approval-id" />
          </label>
        </div>
      )}
      <label className="flex flex-col gap-1 text-sm">
        <span>Expires after (days)</span>
        <input ref={daysRef} type="number" min={1} max={365} className="input input-sm w-32" value={days} onChange={(e) => setDays(Number(e.target.value))} data-testid="token-days" />
      </label>
      {error && <ErrorPanel message={error} testId="token-error" />}
      <MissingNote items={missing.items} testId="token-missing" />
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Cancel</button>
        <button type="submit" className="btn btn-sm btn-primary" disabled={busy} data-testid="token-submit">{busy ? "Creating…" : "Create token"}</button>
      </div>
    </form>
  );
}

function CreateTokenDialog({ open, onClose, onCreated }: { open: boolean; onClose: () => void; onCreated: (t: TokenCreated) => void }) {
  // The form exists only while the dialog is open: it starts empty each time and reads the roles then.
  return (
    <FormDialog open={open} title="Create an API token" onClose={onClose} testId="token-dialog">
      {open && <CreateTokenForm onClose={onClose} onCreated={onCreated} />}
    </FormDialog>
  );
}

function NewToken({ created, onHide }: { created: TokenCreated; onHide: () => void }) {
  const [copied, setCopied] = useState(false);
  return (
    <section className="flex flex-col gap-3 rounded-box border border-base-300 p-4" aria-label="New API token" data-testid="new-token">
      <h3 className="font-semibold">Token for {created.info.name}</h3>
      <p className="text-sm text-base-content/70">Shown only once. Valid until {when(created.info.expiresAt)}.</p>
      <input readOnly className="input input-sm w-full font-mono text-xs" value={created.token} aria-label="API token" data-testid="new-token-value" onFocus={(e) => e.currentTarget.select()} />
      <div className="flex gap-2">
        <button type="button" className="btn btn-sm btn-outline" onClick={() => void navigator.clipboard.writeText(created.token).then(() => setCopied(true), () => setCopied(false))}>{copied ? "Copied" : "Copy token"}</button>
        <button type="button" className="btn btn-sm btn-ghost" onClick={onHide}>Hide token</button>
      </div>
    </section>
  );
}

function TokensSection({ onAuth }: { onAuth: (m: string) => void }) {
  const [tokens, reload] = useLoad<TokenList>(() => client.get("tokens"), onAuth);
  const [creating, setCreating] = useState(false);
  const [created, setCreated] = useState<TokenCreated | null>(null);
  const [toRevoke, setToRevoke] = useState<TokenInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const revoke = async (t: TokenInfo) => {
    setError(null);
    try {
      await client.request("revoke_token", { params: { id: t.id } });
      reload();
    } catch (e) {
      setError(messageOf(e));
    }
  };
  return (
    <>
      <Section title="API tokens" state={tokens} testId="tokens" onRetry={reload}>
        {(l) => (
          <>
            <SectionHeader title="API tokens" count={l.items.filter((t) => state(t) === "Active").length}>
              <button type="button" className="btn btn-sm btn-primary" onClick={() => setCreating(true)} data-testid="token-open">Create token</button>
            </SectionHeader>
            {created && <NewToken created={created} onHide={() => setCreated(null)} />}
            {error && <ErrorPanel message={error} />}
            <TableFrame>
              <thead><tr><th>Name</th><th>Role</th><th>State</th><th className="max-sm:hidden">Last used</th><th className="max-sm:hidden">Expires</th><th><span className="sr-only">Actions</span></th></tr></thead>
              <tbody>
                {l.items.map((t) => (
                  <tr key={t.id} data-testid="token-row" className={state(t) === "Active" ? undefined : "text-base-content/70"}>
                    <td className="font-medium">{t.name}</td>
                    <td data-testid="token-role-cell">
                      <span className="flex flex-wrap items-center gap-2">
                        {roleName(t)}
                        {isLegacy(t) && <Badge testId="token-legacy" title="An older role that reaches further than the built-in role of the same family; being retired">Legacy</Badge>}
                      </span>
                    </td>
                    <td>{state(t)}</td>
                    <td className="max-sm:hidden">{when(t.lastUsedAt)}</td>
                    <td className="max-sm:hidden">{when(t.expiresAt)}</td>
                    <td className="text-right">
                      {state(t) === "Active" && <button type="button" className="btn btn-xs btn-ghost text-error" aria-label={`Revoke token ${t.name}`} onClick={() => setToRevoke(t)}>Revoke</button>}
                    </td>
                  </tr>
                ))}
              </tbody>
            </TableFrame>
          </>
        )}
      </Section>
      <CreateTokenDialog open={creating} onClose={() => setCreating(false)} onCreated={(t) => { setCreated(t); reload(); }} />
      <ConfirmDialog
        open={!!toRevoke}
        title={`Revoke the token ${toRevoke?.name ?? ""}?`}
        body={<p>Anything using it is locked out at once, including this console if you signed in with it.</p>}
        action="Revoke token"
        onCancel={() => setToRevoke(null)}
        onConfirm={() => { const t = toRevoke; setToRevoke(null); if (t) void revoke(t); }}
      />
    </>
  );
}

export function AdministrationView({ me, onAuth }: { me: WhoAmI | null; onAuth: (m: string) => void }) {
  // Until `whoami` has answered, the sections ask for themselves.
  const cluster = !me || me.permissions.includes("read-inventory");
  return (
    <div className="flex flex-col gap-8">
      {me?.permissions.includes("manage-tokens") && <TokensSection onAuth={onAuth} />}
      {cluster && <SystemSection onAuth={onAuth} />}
      {holdsPlatform(me, "cluster.view") && <DatabaseBackupsSection onAuth={onAuth} />}
      {cluster && <ProjectsSection onAuth={onAuth} />}
      {cluster && <ImageMirrorsSection onAuth={onAuth} />}
      {cluster && <MonitoringSection onAuth={onAuth} />}
      {holdsPlatform(me, "cluster.view") && <EffectiveSettingsSection onAuth={onAuth} />}
      {holdsPlatform(me, "support.bundle") && <SupportBundleSection onAuth={onAuth} />}
      <LicenceNoticesSection onAuth={onAuth} />
    </div>
  );
}
