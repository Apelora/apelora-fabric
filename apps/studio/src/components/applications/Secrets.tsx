import { useCallback, useEffect, useId, useRef, useState } from "react";

import { SECRET_NAME } from "@apelora/assembly-model";
import type { SecretItem, SecretList } from "@apelora/api-client";

import { client, messageOf } from "../../features/deploy/api";

/** A secret a design needs, and the modules that read it. */
export interface NeededSecret { name: string; modules: string[] }

/** The application's secrets: names, versions and who set them. `null` while unknown, or when this server has no secret store. */
export function useSecrets(application: string, on: boolean) {
  const [list, setList] = useState<SecretList | null>(null);
  const reload = useCallback(async () => {
    if (!on) return;
    setList(await client.request("application_secrets", { params: { name: application } }).catch(() => null));
  }, [application, on]);
  useEffect(() => { void reload(); }, [reload]);
  return { list, reload };
}

/** Sets one secret: a value nobody sees, or one's own. */
function SetSecret({ application, name, replace, onDone }: { application: string; name: string; replace: boolean; onDone: () => Promise<void> }) {
  const [typing, setTyping] = useState(false);
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const id = useId();
  const run = async (change: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await change();
      setValue("");
      setTyping(false);
      await onDone();
    } catch (e) { setError(messageOf(e)); } finally { setBusy(false); }
  };
  const params = { name: application, secret: name };
  const save = () => {
    if (!value) { setError("Enter a value."); return; }
    void run(() => client.request("set_application_secret", { params, body: { value } }));
  };
  return (
    <div className="flex flex-col gap-2">
      {typing ? (
        // Not a form of its own: it can sit inside the deploy form, so Enter is taken here.
        <div className="flex flex-wrap items-center gap-2">
          <input type="password" className="input input-sm min-w-40 flex-1 font-mono" autoFocus autoComplete="new-password" spellCheck={false} aria-label={`Value of ${name}`} aria-invalid={!!error} aria-describedby={error ? id : undefined} value={value} data-testid="secret-value"
            onChange={(e) => { setValue(e.target.value); setError(null); }}
            onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); if (!busy) save(); } }} />
          <button type="button" className="btn btn-sm" disabled={busy} onClick={save} data-testid="secret-save">{busy ? "Saving…" : "Save value"}</button>
          <button type="button" className="btn btn-sm btn-ghost" disabled={busy} onClick={() => { setTyping(false); setValue(""); setError(null); }}>Cancel</button>
        </div>
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" className="btn btn-sm" disabled={busy} aria-label={`${replace ? "Generate a new" : "Generate"} ${name}`} data-testid="secret-generate"
            onClick={() => void run(() => client.request("generate_application_secret", { params, body: { replace } }))}>{busy ? "Generating…" : replace ? "Generate a new one" : "Generate"}</button>
          <button type="button" className="btn btn-sm btn-ghost" disabled={busy} aria-label={`Enter a value for ${name}`} onClick={() => setTyping(true)} data-testid="secret-enter">Enter a value…</button>
        </div>
      )}
      {error && <p id={id} role="alert" className="text-xs text-error" data-testid="secret-error">{error}</p>}
    </div>
  );
}

const NOT_SET_UP = "This installation cannot keep secrets yet. An administrator has to make its key file first.";

/** What a design needs before it can be deployed: each secret, set or still to set. */
export function NeededSecrets({ application, needed, list, reload }: { application: string; needed: NeededSecret[]; list: SecretList; reload: () => Promise<void> }) {
  return (
    <section className="mt-1 flex flex-col gap-2" aria-labelledby="deploy-secrets-title" data-testid="deploy-secrets">
      <h4 id="deploy-secrets-title" className="text-xs font-semibold">Secrets</h4>
      <p className="text-xs text-base-content/70">{list.configured ? "Nobody can read a value again. Generate one, or enter your own if a person or another program has to know it." : NOT_SET_UP}</p>
      <ul className="divide-y divide-base-300 rounded-box border border-base-300">
        {needed.map((s) => {
          const set = list.items.some((i) => i.name === s.name);
          return (
            <li key={s.name} className="flex flex-col gap-2 px-3 py-2" data-testid="deploy-secret" data-secret={s.name} data-set={set}>
              <div className="flex flex-wrap items-baseline justify-between gap-2">
                <span><span className="font-mono">{s.name}</span><span className="ml-2 text-xs text-base-content/70">for {s.modules.join(", ")}</span></span>
                <span className="flex items-center gap-2 text-xs"><span className={`status ${set ? "status-success" : "status-warning"}`} aria-hidden="true" />{set ? "Set" : "Not set"}</span>
              </div>
              {!set && list.configured && <SetSecret application={application} name={s.name} replace={false} onDone={reload} />}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function SecretRow({ application, item, fixed, reload }: { application: string; item: SecretItem; fixed: boolean; reload: () => Promise<void> }) {
  const [doing, setDoing] = useState<"replace" | "remove" | null>(null);
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await client.request("remove_application_secret", { params: { name: application, secret: item.name }, query: { confirm: typed } });
      await reload();
    } catch (e) { setError(messageOf(e)); } finally { setBusy(false); }
  };
  return (
    <li className="flex flex-col gap-2 px-3 py-2" data-testid="secret-row" data-secret={item.name}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="min-w-0"><span className="font-mono">{item.name}</span><span className="block text-xs text-base-content/70">Version {item.version} · set by {item.updatedByName} on {new Date(item.updatedAt).toLocaleDateString()}</span></span>
        {fixed ? null : doing === null ? (
          <span className="flex gap-2">
            <button type="button" className="btn btn-xs" aria-label={`Replace ${item.name}`} onClick={() => setDoing("replace")} data-testid="secret-replace">Replace…</button>
            <button type="button" className="btn btn-xs" aria-label={`Remove ${item.name}`} onClick={() => setDoing("remove")} data-testid="secret-remove">Remove…</button>
          </span>
        ) : <button type="button" className="btn btn-xs btn-ghost" onClick={() => { setDoing(null); setTyped(""); setError(null); }}>Cancel</button>}
      </div>
      {doing === "replace" && (
        <>
          <p className="text-xs text-base-content/70">Modules get the new value the next time you deploy. A database keeps the password it was first made with: change it inside the database too.</p>
          <SetSecret application={application} name={item.name} replace onDone={async () => { setDoing(null); await reload(); }} />
        </>
      )}
      {doing === "remove" && (
        <div className="flex flex-col gap-2 text-xs">
          <p>The value is gone for good. A version that needs it cannot be deployed until it is set again. Modules that run keep their copy, but a replica that is lost cannot be made again without it.</p>
          <label className="flex flex-col gap-1">Type {item.name} to confirm
            <input className="input input-sm font-mono" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="secret-confirm" />
          </label>
          <button type="button" className="btn btn-sm btn-error self-start" disabled={busy || typed !== item.name} onClick={() => void remove()} data-testid="secret-remove-confirm">{busy ? "Removing…" : "Remove the secret"}</button>
          {error && <p role="alert" className="text-error">{error}</p>}
        </div>
      )}
    </li>
  );
}

/** All secrets of an application, on its Settings tab. Shown only when the control plane has a secret store. `refused` says why this person may only read the list. */
export function ApplicationSecrets({ application, refused }: { application: string; refused: string | null }) {
  const { list, reload } = useSecrets(application, true);
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState("");
  const add = useRef<HTMLButtonElement>(null);
  if (!list) return null;
  const valid = SECRET_NAME.test(name) && !list.items.some((i) => i.name === name);
  const close = () => { setAdding(false); setName(""); add.current?.focus(); };
  return (
    <section className="flex max-w-xl flex-col gap-2 text-sm" aria-labelledby="app-secrets-title" data-testid="app-secrets">
      <h2 id="app-secrets-title" className="text-xs font-semibold">Secrets</h2>
      <p className="text-xs text-base-content/70">{list.configured ? "Passwords and keys that this application's modules read from a file when they start. Nobody can read a value again." : NOT_SET_UP}</p>
      {refused && list.configured && <p className="text-xs" data-testid="secrets-refused">{refused}</p>}
      {list.items.length > 0 && <ul className="divide-y divide-base-300 rounded-box border border-base-300">{list.items.map((i) => <SecretRow key={i.name} application={application} item={i} fixed={!!refused} reload={reload} />)}</ul>}
      {list.configured && !refused && (adding ? (
        <div className="flex flex-col gap-2 rounded-box border border-base-300 px-3 py-2">
          <label className="flex flex-col gap-1 text-xs">Name of the secret
            <input className="input input-sm font-mono" autoFocus autoComplete="off" spellCheck={false} value={name} onChange={(e) => setName(e.target.value)} aria-describedby="app-secret-hint" data-testid="secret-name" />
            <span id="app-secret-hint" className="text-base-content/70">{list.items.some((i) => i.name === name) ? "It is set already. Use Replace on its row." : "Lowercase letters, digits, dots, hyphens and underscores. Use the name that the module's settings give."}</span>
          </label>
          {valid && <SetSecret key={name} application={application} name={name} replace={false} onDone={async () => { close(); await reload(); }} />}
          <button type="button" className="btn btn-xs btn-ghost self-start" onClick={close}>Cancel</button>
        </div>
      ) : <button ref={add} type="button" className="btn btn-sm self-start" onClick={() => setAdding(true)} data-testid="secret-add">Add a secret…</button>)}
    </section>
  );
}
