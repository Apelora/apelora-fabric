import { useEffect, useId, useRef, useState } from "react";

import type { OrganizationDto, RegistryAccount, RegistryAccountList, RegistryAccountSet } from "@apelora/api-client";

import { ConfirmDialog, DocsLink, ErrorPanel, FormDialog, MissingNote, Notice, Section, useMissing } from "../../components/ui";
import { client, useLoad } from "../../lib/api";
import { DOCS, settingDoc } from "../../lib/docs";
import { fmtDate, useRun } from "../../lib/identity";

const hostOf = (server: string) => server.replace(/^https?:\/\//, "");

/** Adds an account, or gives one a new password. The password is sent once and never shown again. */
function AccountDialog({ open, org, registries, replacing, onAuth, onClose, onSaved }: {
  open: boolean; org: OrganizationDto; registries: string[]; replacing: RegistryAccount | null;
  onAuth: (m: string) => void; onClose: () => void; onSaved: (a: RegistryAccountSet) => void;
}) {
  const [server, setServer] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const save = useRun(onAuth);
  const id = useId();
  const refs = { server: useRef<HTMLSelectElement>(null), username: useRef<HTMLInputElement>(null), password: useRef<HTMLInputElement>(null) };
  const missing = useMissing([!server && "Choose a registry.", !username.trim() && "Type the user name.", !password && "Type the password or token."]);

  useEffect(() => {
    // Also when it closes: the password does not stay in the page.
    setServer(replacing?.server ?? (registries.length === 1 ? registries[0]! : ""));
    setUsername(replacing?.username ?? "");
    setPassword("");
    save.setError(null);
    missing.reset();
  }, [open, replacing]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <FormDialog open={open} title={replacing ? `Replace the account at ${hostOf(replacing.server)}` : "Add a registry account"} onClose={onClose} testId="registry-dialog">
      <form className="flex flex-col gap-3" noValidate onSubmit={(e) => {
        e.preventDefault();
        if (save.busy) return;
        if (!missing.check()) { (!server ? refs.server : !username.trim() ? refs.username : refs.password).current?.focus(); return; }
        void save.run(async () => onSaved(await client.request("set_registry_account", { params: { org: org.id }, body: { server, username: username.trim(), password } })));
      }}>
        <p className="text-sm text-base-content/70">Everyone who designs or deploys in {org.name} can use every image this account can read.</p>
        {!replacing && (
          <div className="flex flex-col gap-1 text-sm">
            <label htmlFor={`${id}-server`}>Registry</label>
            <select ref={refs.server} id={`${id}-server`} className="select select-sm w-full" value={server} onChange={(e) => setServer(e.target.value)} required data-testid="registry-server">
              <option value="" disabled>Choose…</option>
              {registries.map((r) => <option key={r} value={r}>{hostOf(r)}</option>)}
            </select>
          </div>
        )}
        <div className="flex flex-col gap-1 text-sm">
          <label htmlFor={`${id}-user`}>User name</label>
          <input ref={refs.username} id={`${id}-user`} className="input input-sm w-full" value={username} onChange={(e) => setUsername(e.target.value)} maxLength={255} required autoComplete="off" spellCheck={false} data-testid="registry-username" />
        </div>
        <div className="flex flex-col gap-1 text-sm">
          <label htmlFor={`${id}-password`}>Password or access token</label>
          <input ref={refs.password} id={`${id}-password`} type="password" className="input input-sm w-full" value={password} onChange={(e) => setPassword(e.target.value)} required autoComplete="new-password" aria-describedby={`${id}-hint`} data-testid="registry-password" />
          <span id={`${id}-hint`} className="text-xs text-base-content/60">Use a token that can only read images: Incus keeps a readable copy on your servers. <DocsLink href={DOCS.registryAccounts}>Where it is kept</DocsLink></span>
        </div>
        {save.error && <ErrorPanel message={save.error} testId="registry-error" />}
        <MissingNote items={missing.items} testId="registry-missing" />
        <div className="modal-action mt-0">
          <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Cancel</button>
          <button type="submit" className="btn btn-sm btn-primary" disabled={save.busy} data-testid="registry-save">{save.busy ? "Signing in…" : replacing ? "Replace account" : "Add account"}</button>
        </div>
      </form>
    </FormDialog>
  );
}

/** Why no account can be added, or nothing. */
function Unavailable({ list }: { list: RegistryAccountList }) {
  if (!list.configured) {
    return <Notice tone="warn" testId="registry-no-key">Accounts cannot be stored yet. An administrator sets the <DocsLink href={settingDoc("APELORA_SECRET_KEY_FILE")}>encryption key file</DocsLink> first.</Notice>;
  }
  if (list.registries.length === 0) {
    return <p className="text-sm text-base-content/70" data-testid="registry-none">This installation fetches images only through its own mirrors, so no account is used.</p>;
  }
  return null;
}

/** An organization's accounts at container registries, for images that need a sign-in (ADR 0035). */
export function RegistryAccounts({ org, onAuth }: { org: OrganizationDto; onAuth: (m: string) => void }) {
  const [state, reload] = useLoad<RegistryAccountList>(() => client.request("registry_accounts", { params: { org: org.id } }), onAuth);
  const [dialog, setDialog] = useState<{ replacing: RegistryAccount | null } | null>(null);
  const [removing, setRemoving] = useState<RegistryAccount | null>(null);
  const [notice, setNotice] = useState<{ tone: "ok" | "warn"; text: string } | null>(null);
  const action = useRun(onAuth);
  // `registry.manage` held for another organization only: nothing to manage in this one.
  if (state.kind === "error" && state.code === "forbidden") return null;
  return (
    <div className="mt-2 flex flex-col gap-2 pl-4" data-testid="registry-accounts">
      <Section title={`Registry accounts of ${org.name}`} state={state} testId="registry-section" onRetry={reload}>
        {(list) => {
          const free = list.registries.filter((r) => !list.items.some((a) => a.server === r));
          return (
            <>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h2 className="text-sm font-semibold">Registry accounts <span className="font-normal text-base-content/60">({list.items.length})</span></h2>
                {list.configured && free.length > 0 && <button type="button" className="btn btn-xs btn-outline" onClick={() => setDialog({ replacing: null })} data-testid="registry-open">Add account…</button>}
              </div>
              {notice && <Notice tone={notice.tone} testId="registry-notice">{notice.text}</Notice>}
              {action.error && <ErrorPanel message={action.error} testId="registry-action-error" />}
              <Unavailable list={list} />
              {list.items.length === 0
                ? list.configured && list.registries.length > 0 && <p className="text-sm text-base-content/70" data-testid="registry-empty">None yet. Public images need no account; add one for images that need a sign-in.</p>
                : (
                  <ul className="divide-y divide-base-300 rounded-box border border-base-300">
                    {list.items.map((a) => (
                      <li key={a.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-2 text-sm" data-testid="registry-account">
                        <span className="font-medium [overflow-wrap:anywhere]">{hostOf(a.server)}</span>
                        <span className="[overflow-wrap:anywhere]">{a.username}</span>
                        <span className="text-xs text-base-content/60">set {fmtDate(a.updatedAt)} by {a.updatedByName}</span>
                        <span className="ml-auto flex gap-1">
                          {list.configured && list.registries.includes(a.server) && <button type="button" className="btn btn-xs btn-ghost" aria-label={`Replace the account at ${hostOf(a.server)}`} onClick={() => setDialog({ replacing: a })} data-testid="registry-replace">Replace…</button>}
                          <button type="button" className="btn btn-xs btn-ghost text-error" aria-label={`Remove the account at ${hostOf(a.server)}`} onClick={() => setRemoving(a)} data-testid="registry-remove">Remove…</button>
                        </span>
                      </li>
                    ))}
                  </ul>
                )}
              <AccountDialog open={!!dialog} org={org} registries={free} replacing={dialog?.replacing ?? null} onAuth={onAuth} onClose={() => setDialog(null)}
                onSaved={({ account: a, checked }) => { setDialog(null); setNotice(checked ? { tone: "ok", text: `Signed in to ${hostOf(a.server)} as ${a.username}. The account is saved.` } : { tone: "warn", text: `The account at ${hostOf(a.server)} is saved, but not checked: the registry asked for no sign-in. Look up one of its private images in the Studio to be sure.` }); reload(); }} />
            </>
          );
        }}
      </Section>
      <ConfirmDialog open={!!removing} busy={action.busy} title={removing ? `Remove the account at ${hostOf(removing.server)}?` : ""} action="Remove account" typeToConfirm={removing ? hostOf(removing.server) : undefined}
        body={<p>Running applications keep running, but its images cannot be deployed until you add it again. Withdraw the password at the registry too: Incus can still have it.</p>}
        onCancel={() => setRemoving(null)}
        onConfirm={() => {
          const a = removing!;
          void action.run(() => client.request("remove_registry_account", { params: { org: org.id, account: a.id }, query: { confirm: a.server } }))
            .then((ok) => { setRemoving(null); if (ok) { setNotice({ tone: "ok", text: `The account at ${hostOf(a.server)} is removed. Withdraw its password or token at the registry too.` }); reload(); } });
        }} />
    </div>
  );
}
