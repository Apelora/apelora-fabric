// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react";

import { ApiRequestError, type SectorInfo, type SectorList, type SectorState, type WhoAmI } from "@apelora/api-client";

import { Badge, ConfirmDialog, DocsLink, ErrorPanel, FormDialog, MissingNote, Notice, Section, SectionHeader, TableFrame, WarningText, sentence, useMissing, type Tone } from "../../components/ui";
import { DOCS } from "../../lib/docs";
import { client, messageOf, useLoad } from "../../lib/api";
import { holdsPlatform } from "../../lib/identity";

const STATE: Record<SectorState, { label: string; tone: Tone }> = {
  connected: { label: "Connected", tone: "ok" },
  unreachable: { label: "Unreachable", tone: "error" },
  "not-configured": { label: "Identity missing", tone: "warn" },
};

const NAME = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const CREDENTIALS = /^[A-Z0-9_]{1,40}$/;

/** Registers another Incus cluster. Only names are sent; the identity's files stay on the control plane. */
function AddSector({ open, onClose, onAdded, onAuth }: { open: boolean; onClose: () => void; onAdded: () => void; onAuth: (m: string) => void }) {
  const [form, setForm] = useState({ name: "", site: "", url: "https://", credentials: "" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const set = (k: keyof typeof form) => (e: React.ChangeEvent<HTMLInputElement>) => setForm((f) => ({ ...f, [k]: e.target.value }));
  const urlOk = /^https:\/\/[^/?#@\s]+\/?$/.test(form.url);
  const missing = useMissing([
    !form.name ? "Type the sector's name." : !NAME.test(form.name) && "Correct the sector's name: the hint under it says how.",
    !form.site ? "Type the site." : !NAME.test(form.site) && "Correct the site: the hint under it says how.",
    !urlOk && (form.url === "https://" || !form.url ? "Type the Incus address." : "Correct the Incus address: https://host:port."),
    !form.credentials ? "Type a credentials name." : !CREDENTIALS.test(form.credentials) && "Correct the credentials name: capital letters, digits and '_'.",
  ]);
  const close = () => { missing.reset(); onClose(); };
  // The settings that name the identity's files, once there is a name to put in them.
  const vars = CREDENTIALS.test(form.credentials) ? ["CLIENT_CERT", "CLIENT_KEY", "SERVER_CERT"].map((f) => `APELORA_SECTOR_${form.credentials}_${f}`) : [];
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await client.request("add_sector", { body: form });
      onAdded();
      close();
      setForm({ name: "", site: "", url: "https://", credentials: "" });
    } catch (e) {
      if (e instanceof ApiRequestError && e.unauthenticated) onAuth(e.message);
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  const field = (k: keyof typeof form, label: string, hint: string, mono = false) => (
    <label className="flex flex-col gap-1 text-sm">
      <span>{label}</span>
      <input className={`input input-sm w-full ${mono ? "font-mono" : ""}`} value={form[k]} onChange={set(k)} autoComplete="off" spellCheck={false} data-testid={`sector-${k}`} />
      <span className="text-xs text-base-content/60">{hint}</span>
    </label>
  );
  return (
    <FormDialog open={open} title="Register a sector" onClose={close} testId="sector-dialog">
      <p className="text-sm text-base-content/80">Another Incus cluster, in this site or another. Applications deploy into it once it admits their project.</p>
      {field("name", "Sector", "Lowercase letters, digits and '-', e.g. rack-b1")}
      {field("site", "Site", "The data centre it is in, e.g. site-b")}
      {field("url", "Incus address", "https://host:port of its Incus API", true)}
      {field("credentials", "Credentials name", "Capital letters, digits and '_'", true)}
      <div className="rounded-box border border-base-300 bg-base-200 px-3 py-2 text-xs" data-testid="sector-vars">
        {vars.length === 0 ? <p>Type a credentials name to see the three settings that name the identity's files.</p> : (
          <>
            <p className="mb-1">Before it connects, put the sector's Incus identity on the control plane's host and name its files in these settings:</p>
            <ul className="font-mono">{vars.map((v) => <li key={v}>{v}</li>)}</ul>
            <p className="mt-1"><DocsLink href={DOCS.sectors}>Put a sector's identity on the control plane</DocsLink></p>
          </>
        )}
      </div>
      {error && <ErrorPanel message={error} testId="sector-error" />}
      <MissingNote items={missing.items} testId="sector-missing" />
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-ghost" onClick={close}>Cancel</button>
        <button type="button" className="btn btn-sm btn-primary" disabled={busy} onClick={() => { if (missing.check()) void save(); }} data-testid="sector-save">{busy ? "Registering…" : "Register"}</button>
      </div>
    </FormDialog>
  );
}

const PROJECT = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

/** Sets the Incus projects (environments) a sector admits. Its administrator prepares each project there. */
function AdmitProjects({ sector, onClose, onSaved, onAuth }: { sector: SectorInfo | null; onClose: () => void; onSaved: () => void; onAuth: (m: string) => void }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [shown, setShown] = useState<string | null>(null);
  if (sector && shown !== sector.name) {
    setShown(sector.name);
    setText(sector.projects.map((p) => p.name).join(", "));
    setError(null);
  }
  const names = text.split(/[\s,]+/).filter(Boolean);
  const bad = names.find((n) => !PROJECT.test(n));
  const close = () => { setShown(null); onClose(); };
  const save = async () => {
    if (!sector) return;
    setBusy(true);
    setError(null);
    try {
      await client.request("change_sector", { params: { name: sector.name }, body: { projects: names } });
      onSaved();
      close();
    } catch (e) {
      if (e instanceof ApiRequestError && e.unauthenticated) onAuth(e.message);
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <FormDialog open={!!sector} title={`Projects ${sector?.name ?? ""} admits`} onClose={close} testId="sector-projects-dialog">
      <p className="text-sm text-base-content/80">Applications in these Incus projects can be deployed into {sector?.name}. Its administrator creates each project there as a restricted project and gives this control plane's identity access to it.</p>
      <label className="flex flex-col gap-1 text-sm">
        <span>Projects</span>
        <input className="input input-sm w-full font-mono" value={text} onChange={(e) => setText(e.target.value)} autoComplete="off" spellCheck={false} aria-invalid={!!bad} aria-describedby="sector-projects-hint" data-testid="sector-projects-input" />
        <span id="sector-projects-hint" className={`text-xs ${bad ? "text-error" : "text-base-content/60"}`}>{bad ? `${bad} is not a project name.` : "Separated by commas. Leave empty to admit none."}</span>
      </label>
      {error && <ErrorPanel message={error} testId="sector-projects-error" />}
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-ghost" onClick={close}>Cancel</button>
        <button type="button" className="btn btn-sm btn-primary" disabled={busy || !!bad} onClick={() => void save()} data-testid="sector-projects-save">{busy ? "Saving…" : "Save"}</button>
      </div>
    </FormDialog>
  );
}

function Projects({ s }: { s: SectorInfo }) {
  if (s.home) return <span className="text-xs text-base-content/60">All of this control plane's</span>;
  if (!s.projects.length) return <span className="text-xs text-base-content/60">None admitted</span>;
  return (
    <ul className="flex flex-col gap-1" data-testid="sector-projects">
      {s.projects.map((p) => (
        <li key={p.name} className="text-sm" data-testid="sector-project" data-ready={p.ready}>
          <span className={`status mr-2 ${p.ready ? "status-success" : "status-warning"}`} aria-hidden="true" />
          <span className="font-mono">{p.name}</span>
          <span className="sr-only">{p.ready ? " ready" : " not ready"}</span>
          {!p.ready && p.detail && <span className="mt-1 block text-xs text-base-content/70">{sentence(p.detail)}</span>}
        </li>
      ))}
    </ul>
  );
}

function Row({ s, canManage, onForget, onProjects }: { s: SectorInfo; canManage: boolean; onForget: (s: SectorInfo) => void; onProjects: (s: SectorInfo) => void }) {
  const st = STATE[s.state];
  return (
    <tr data-testid="sector-row" data-state={s.state}>
      <td>
        <span className="font-medium">{s.name}</span>
        {s.home && <span className="ml-2 badge badge-sm badge-ghost">home</span>}
      </td>
      <td>{s.site}</td>
      <td className="font-mono text-xs">{s.url ?? "this control plane's Incus"}</td>
      <td>
        <Badge tone={st.tone}>{st.label}</Badge>
        {s.detail && <span className="mt-1 block text-xs text-base-content/70">{sentence(s.detail)}</span>}
        {s.state === "not-configured" && s.credentialVars.length > 0 && (
          <span className="mt-1 block text-xs text-base-content/70">Set {s.credentialVars.join(", ")} on the control plane.</span>
        )}
      </td>
      <td className="tabular-nums">
        {s.members ?? "—"}
        {s.warning && <WarningText testId="sector-warning">{sentence(s.warning)}</WarningText>}
      </td>
      <td className="tabular-nums">{s.incusVersion ?? "—"}</td>
      <td><Projects s={s} /></td>
      <td className="text-right whitespace-nowrap">
        {canManage && !s.home && (
          <>
            <button type="button" className="btn btn-xs btn-ghost" onClick={() => onProjects(s)} aria-label={`Projects ${s.name} admits`} data-testid="sector-edit-projects">Projects…</button>
            <button type="button" className="btn btn-xs btn-ghost text-error" onClick={() => onForget(s)} aria-label={`Forget ${s.name}`} data-testid="sector-forget">Forget…</button>
          </>
        )}
      </td>
    </tr>
  );
}

/**
 * Servers → Sectors (ADR 0008, ADR 0018): the Incus cluster this control plane runs against and the
 * others it has been told about, each with whether it answers now and the projects it admits.
 * Platform administrators register and forget sectors and set the projects; nothing is changed in
 * any cluster.
 */
export function SectorsTab({ me, onAuth }: { me: WhoAmI | null; onAuth: (m: string) => void }) {
  const [list, reload] = useLoad<SectorList>(() => client.get("sectors"), onAuth);
  const canManage = holdsPlatform(me, "cluster.manage");
  const [adding, setAdding] = useState(false);
  const [forget, setForget] = useState<SectorInfo | null>(null);
  const [admitting, setAdmitting] = useState<SectorInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const confirmForget = async () => {
    if (!forget) return;
    setBusy(true);
    setError(null);
    try {
      await client.request("remove_sector", { params: { name: forget.name }, query: { confirm: forget.name } });
      setForget(null);
      reload();
    } catch (e) {
      setError(messageOf(e));
      setForget(null);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Section title="Sectors" hidden state={list} testId="sectors" onRetry={reload}>
      {(l) => (
        <>
          <SectionHeader title="Sectors" count={l.items.length} source={l.source} hidden>
            {canManage && <button type="button" className="btn btn-sm btn-primary" onClick={() => setAdding(true)} data-testid="sector-add">Register a sector…</button>}
          </SectionHeader>
          <Notice tone="info" testId="sectors-note">{l.note}</Notice>
          <TableFrame>
            <thead><tr><th>Sector</th><th>Site</th><th>Incus</th><th>State</th><th>Members</th><th>Release</th><th>Projects</th><th><span className="sr-only">Actions</span></th></tr></thead>
            <tbody>{l.items.map((s) => <Row key={`${s.home}-${s.name}`} s={s} canManage={canManage} onForget={setForget} onProjects={setAdmitting} />)}</tbody>
          </TableFrame>
          {error && <ErrorPanel message={error} testId="sectors-error" />}
          <AdmitProjects sector={admitting} onClose={() => setAdmitting(null)} onSaved={reload} onAuth={onAuth} />
          <AddSector open={adding} onClose={() => setAdding(false)} onAdded={reload} onAuth={onAuth} />
          <ConfirmDialog
            open={!!forget}
            title={`Forget ${forget?.name ?? ""}?`}
            body="Apelora stops reading this cluster. Nothing changes in it, and its instances keep running."
            action="Forget sector"
            typeToConfirm={forget?.name}
            busy={busy}
            onConfirm={() => void confirmForget()}
            onCancel={() => setForget(null)}
          />
        </>
      )}
    </Section>
  );
}
