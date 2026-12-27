import { useState, type FormEvent } from "react";

import type {
  OrphanList, ScheduleState, StoragePoolReport, StorageVolume, StorageVolumeList, WhoAmI,
} from "@apelora/api-client";

import { plural } from "@apelora/assembly-model";

import { Badge, ErrorPanel, FormDialog, Notice, Section, SectionHeader, TableFrame, sentence, type Tone } from "../components/ui";
import { client, messageOf, useLoad } from "../lib/api";
import { fmtTime } from "../lib/identity";
import { can } from "../lib/permissions";
import { size } from "../lib/size";
import { Meter, bytes } from "./Health";
import { BackupsDialog, every, scheduleText, type BackupsTarget } from "./StorageBackups";

// ---- pools --------------------------------------------------------------------------------------

function Pools({ onAuth }: { onAuth: (m: string) => void }) {
  const [state, reload] = useLoad<StoragePoolReport>(() => client.get("storage_pool_usage"), onAuth);
  return (
    <Section title="Storage pools" state={state} testId="storage-pools" onRetry={reload}>
      {(r) => (
        <>
          <SectionHeader title="Storage pools" count={r.items.length} source={r.source} />
          {/* A list rather than a table: on phones each pool's meters take the full width. */}
          <ul className="divide-y divide-base-300 rounded-box border border-base-300">
              {r.items.map((p) => (
                <li key={p.name} className="grid gap-3 px-4 py-3 text-sm sm:grid-cols-[minmax(0,1fr)_minmax(0,2fr)]" data-testid="storage-pool-row">
                  <div>
                    <span className="font-medium">{p.name}</span>
                    <span className="block text-xs text-base-content/70">
                      {[p.role === "volumes" ? "Application volumes" : p.role === "backups" ? "Backups" : null, p.shared ? "Shared by every server" : null, p.status !== "Created" ? p.status : null].filter(Boolean).join(", ") || "Not used by Apelora"}
                    </span>
                    <span className="block text-xs text-base-content/70">Driver {p.driver}</span>
                  </div>
                  <div>
                    {p.total ? (
                      <div className="flex flex-col gap-2">
                        <Meter label={p.shared || p.members.length < 2 ? "Used" : "All servers"} used={p.total.usedBytes} total={p.total.totalBytes} text={`${bytes(p.total.usedBytes)} of ${bytes(p.total.totalBytes)}`} testId="storage-pool-total" />
                        {!p.shared && p.members.length > 1 && p.members.map((m) => (
                          <Meter key={m.member} label={m.member} used={m.usedBytes} total={m.totalBytes} text={`${bytes(m.usedBytes)} of ${bytes(m.totalBytes)}`} testId="storage-pool-member" />
                        ))}
                      </div>
                    ) : <span className="text-sm text-base-content/70">No server reported its space</span>}
                    {p.unreadable.length > 0 && <p className="mt-1 text-xs text-base-content/70">Not read: {p.unreadable.join("; ")}</p>}
                  </div>
                </li>
              ))}
          </ul>
        </>
      )}
    </Section>
  );
}

// ---- volumes ------------------------------------------------------------------------------------

const volumeState = (v: StorageVolume): { label: string; tone: Tone } =>
  v.state === "attached" ? { label: `In use by ${v.usedBy.join(", ")}`, tone: "ok" }
    : v.state === "retained" ? { label: "Kept, not in use", tone: "neutral" }
    : v.state === "missing" ? { label: "Not found in Incus", tone: "error" }
    : { label: "Not read from Incus", tone: "neutral" };

const INTERVALS = [15, 60, 360, 720, 1440, 10080];

function ScheduleFields({ legend, value, onChange, disabled, note, testId }: { legend: string; value: { on: boolean; every: number; keep: number }; onChange: (v: { on: boolean; every: number; keep: number }) => void; disabled?: boolean; note?: string; testId: string }) {
  return (
    <fieldset className="flex flex-col gap-2 rounded-box border border-base-300 p-3" data-testid={testId}>
      <legend className="px-1 text-sm font-semibold">{legend}</legend>
      <label className="flex min-h-6 items-center gap-2 text-sm">
        <input type="checkbox" className="checkbox checkbox-sm" checked={value.on} disabled={disabled} onChange={(e) => onChange({ ...value, on: e.target.checked })} />
        <span>On a schedule</span>
      </label>
      {note && <p className="text-xs text-base-content/70">{note}</p>}
      {value.on && (
        <div className="flex flex-wrap gap-3">
          <label className="flex flex-col gap-1 text-sm">
            <span>How often</span>
            <select className="select select-sm w-40" value={value.every} onChange={(e) => onChange({ ...value, every: Number(e.target.value) })}>
              {[...new Set([...INTERVALS, value.every])].sort((a, b) => a - b).map((m) => <option key={m} value={m}>{sentence(every(m))}</option>)}
            </select>
          </label>
          <label className="flex flex-col gap-1 text-sm">
            <span>Keep the newest</span>
            <input type="number" min={1} max={50} className="input input-sm w-24 tabular-nums" value={value.keep} onChange={(e) => onChange({ ...value, keep: Number(e.target.value) })} />
          </label>
        </div>
      )}
    </fieldset>
  );
}

/** Editing a volume's snapshot and backup schedules. */
function SchedulesDialog({ volume, backupPool, onClose, onSaved }: { volume: StorageVolume | null; backupPool: string | null; onClose: () => void; onSaved: (m: string) => void }) {
  const init = (s: ScheduleState | null | undefined, every: number, keep: number) => ({ on: !!s, every: s?.everyMinutes ?? every, keep: s?.keep ?? keep });
  const [snap, setSnap] = useState(() => init(volume?.schedules.snapshots, 60, 24));
  const [back, setBack] = useState(() => init(volume?.schedules.backups, 1440, 7));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  if (!volume) return null;
  const valid = (v: { on: boolean; keep: number }) => !v.on || (Number.isInteger(v.keep) && v.keep >= 1 && v.keep <= 50);
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await client.request("set_volume_schedules", {
        params: { name: volume.application, volume: volume.incusName },
        body: { snapshots: snap.on ? { everyMinutes: snap.every, keep: snap.keep } : null, backups: back.on ? { everyMinutes: back.every, keep: back.keep } : null },
      });
      onSaved(`Schedules of ${volume.incusName} saved. A new schedule first runs within a minute.`);
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <FormDialog open title={`Schedules of ${volume.incusName}`} onClose={onClose} testId="schedules-dialog">
      <form className="flex flex-col gap-3" onSubmit={(e) => void save(e)}>
        <ScheduleFields legend="Snapshots" value={snap} onChange={setSnap} testId="schedule-snapshots"
          note="In the volume's own pool. They protect against mistakes, not against losing the server." />
        <ScheduleFields legend="Backups" value={back} onChange={setBack} testId="schedule-backups" disabled={!backupPool && !back.on}
          note={backupPool ? `Copies into pool ${backupPool}, on another server where there is one.` : "No backup pool is set, so backups cannot be scheduled. Whoever runs Apelora sets one."} />
        {error && <ErrorPanel message={sentence(error)} testId="schedules-error" />}
        <div className="modal-action mt-0">
          <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Cancel</button>
          <button type="submit" className="btn btn-sm btn-primary" disabled={busy || !valid(snap) || !valid(back) || (back.on && !backupPool)} data-testid="schedules-save">{busy ? "Saving…" : "Save schedules"}</button>
        </div>
      </form>
    </FormDialog>
  );
}

function Volumes({ me, onAuth }: { me: WhoAmI | null; onAuth: (m: string) => void }) {
  const [state, reload] = useLoad<StorageVolumeList>(() => client.get("storage_volumes"), onAuth);
  const [backups, setBackups] = useState<BackupsTarget | null>(null);
  const [scheduling, setScheduling] = useState<StorageVolume | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const canDeploy = can(me, "application.deploy", "deploy");
  return (
    <Section title="Application volumes" state={state} testId="storage-volumes" onRetry={reload}>
      {(l) => (
        <>
          <SectionHeader title="Application volumes" count={l.items.length} source={l.source} />
          {done && <p className="text-sm" role="status" data-testid="storage-volumes-notice">{done}</p>}
          {l.incusError && <Notice tone="warn" testId="storage-volumes-incus">Incus could not be read, so the state of each volume is unknown: {l.incusError}</Notice>}
          {l.items.length === 0 ? <p className="text-sm text-base-content/70">No application has a volume. Volumes are added to a module in the Studio.</p> : (
            <TableFrame>
              <thead><tr><th>Volume</th><th className="max-sm:hidden">Protection</th><th><span className="sr-only">Actions</span></th></tr></thead>
              <tbody>
                {l.items.map((v) => {
                  const st = volumeState(v);
                  const failing = v.schedules.snapshots?.error ?? v.schedules.backups?.error;
                  return (
                    <tr key={`${v.application}/${v.incusName}`} data-testid="storage-volume-row">
                      <td className="align-top break-words">
                        <span className="block text-sm font-medium">{v.incusName}</span>
                        <span className="block text-xs">{size(v.sizeMib)}, {v.name} of {v.moduleName ?? v.module} in {v.application}</span>
                        <span className="block text-xs text-base-content/70">Pool {v.pool}{v.member ? ` on ${v.member}` : ""}</span>
                        <span className="mt-1 block"><Badge tone={st.tone} testId="storage-volume-state">{st.label}</Badge></span>
                      </td>
                      <td className="align-top text-sm max-sm:hidden" data-testid="storage-volume-protection">
                        <span className="block">{scheduleText("Snapshots", v.schedules.snapshots)}</span>
                        <span className="block">{scheduleText("Backups", v.schedules.backups)}</span>
                        <span className="block text-xs text-base-content/70">{v.backups === 0 ? "No backups" : `${plural(v.backups, "backup")}, newest ${fmtTime(v.lastBackupAt)}`}</span>
                        {failing && <span className="block text-xs text-error">Last scheduled run failed: {failing}</span>}
                      </td>
                      <td className="align-top text-right">
                        <div className="flex flex-wrap justify-end gap-1">
                          <button type="button" className="btn btn-xs btn-ghost" aria-label={`Backups of ${v.incusName}`} onClick={() => { setDone(null); setBackups({ application: v.application, volume: v.incusName, name: v.name, users: v.usedBy }); }} data-testid="storage-volume-backups">Backups…</button>
                          {canDeploy && <button type="button" className="btn btn-xs btn-ghost" aria-label={`Schedules of ${v.incusName}`} onClick={() => { setDone(null); setScheduling(v); }} data-testid="storage-volume-schedules">Schedules…</button>}
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </TableFrame>
          )}
          <BackupsDialog me={me} target={backups} onClose={() => setBackups(null)} onChanged={reload} />
          {scheduling && (
            <SchedulesDialog key={scheduling.incusName} volume={scheduling} backupPool={l.backupPool ?? null} onClose={() => setScheduling(null)}
              onSaved={(m) => { setScheduling(null); setDone(m); reload(); }} />
          )}
        </>
      )}
    </Section>
  );
}

// ---- orphans ------------------------------------------------------------------------------------

function Orphans({ onAuth }: { onAuth: (m: string) => void }) {
  const [state, reload] = useLoad<OrphanList>(() => client.get("orphan_volumes"), onAuth);
  return (
    <Section title="Volumes no application uses" state={state} testId="storage-orphans" onRetry={reload}>
      {(o) => (
        <>
          <SectionHeader title="Volumes no application uses" count={o.items.length} source={o.source} />
          <p className="text-sm text-base-content/70">Projects looked at: {o.projects.join(", ")}. Apelora never deletes these.</p>
          {o.items.length === 0 ? <p className="text-sm text-base-content/70" data-testid="storage-orphans-empty">None. Every custom volume belongs to an application or a backup.</p> : (
            <TableFrame>
              <thead><tr><th>Volume</th><th>Size</th><th className="max-sm:hidden">Why it is listed</th></tr></thead>
              <tbody>
                {o.items.map((v) => (
                  <tr key={`${v.project}/${v.pool}/${v.member}/${v.name}`} data-testid="storage-orphan-row">
                    <td className="align-top break-words">
                      <span className="block text-sm font-medium">{v.name}</span>
                      <span className="block text-xs text-base-content/70">Pool {v.pool}{v.member ? ` on ${v.member}` : ""} in project {v.project}</span>
                      {v.usedBy.length > 0 && <span className="block text-xs">Used by {v.usedBy.join(", ")}</span>}
                      <span className="block text-xs text-base-content/70 sm:hidden">{v.reason}</span>
                    </td>
                    <td className="align-top tabular-nums">{v.sizeMib != null ? size(v.sizeMib) : "—"}</td>
                    <td className="align-top text-sm max-sm:hidden">{v.reason}</td>
                  </tr>
                ))}
              </tbody>
            </TableFrame>
          )}
        </>
      )}
    </Section>
  );
}

/**
 * Storage (`#/storage`): pools and how full they are, every application volume with its
 * schedules and backups (back up now, restore from a backup), and the volumes no application
 * uses. Pools and orphans need `cluster.view`; volumes are listed per application the caller may see.
 */
export function StorageView({ me, onAuth }: { me: WhoAmI | null; onAuth: (m: string) => void }) {
  const infra = can(me, "cluster.view", "read-inventory");
  const apps = can(me, "application.view", "read-inventory");
  return (
    <div className="flex flex-col gap-8">
      {infra && <Pools onAuth={onAuth} />}
      {apps && <Volumes me={me} onAuth={onAuth} />}
      {infra && <Orphans onAuth={onAuth} />}
      {!infra && !apps && <p className="text-sm text-base-content/70">Nothing here is visible to you: storage needs permission to see the cluster or an application.</p>}
    </div>
  );
}
