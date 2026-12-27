import { useEffect, useRef, useState } from "react";

import type { Job, RestorePlan, ScheduleState, VolumeBackupItem, VolumeBackupList, VolumeExportItem, VolumeExportList, WhoAmI } from "@apelora/api-client";

import { JobStatus } from "../components/jobs";
import { DocsLink, ErrorPanel, FormDialog, Notice, TableFrame, sentence } from "../components/ui";
import { client, followJob, idempotencyKey, messageOf } from "../lib/api";
import { settingDoc } from "../lib/docs";
import { fmtTime } from "../lib/identity";
import { can } from "../lib/permissions";
import { jobHref } from "../lib/routes";
import { size } from "../lib/size";
import { ExportStep, ExportsList, ImportStep } from "./StorageExports";

/** "every hour", "every 6 hours", "every day", "every 15 minutes". */
export function every(minutes: number): string {
  if (minutes % 10080 === 0) return minutes === 10080 ? "every week" : `every ${minutes / 10080} weeks`;
  if (minutes % 1440 === 0) return minutes === 1440 ? "every day" : `every ${minutes / 1440} days`;
  if (minutes % 60 === 0) return minutes === 60 ? "every hour" : `every ${minutes / 60} hours`;
  return `every ${minutes} minutes`;
}

export function scheduleText(kind: "Snapshots" | "Backups", s: ScheduleState | null | undefined): string {
  return s ? `${kind} ${every(s.everyMinutes)}, keeping ${s.keep}` : `${kind}: not scheduled`;
}

function backupKind(b: VolumeBackupItem): string {
  if (b.beforeRestore) return "Safety copy before a restore";
  return b.scheduled ? "Scheduled" : "On request";
}

/** The volume whose backups are open. */
export type BackupsTarget = { application: string; volume: string; name: string; users: string[] };

/** Follows one job to its end and reports it; returns the final job. */
function useFollow() {
  const [job, setJob] = useState<Job | null>(null);
  const [error, setError] = useState<string | null>(null);
  const follow = (id: string) => new Promise<Job>((resolve) => {
    setError(null);
    followJob(id, (j) => { setJob(j); if (j.status !== "pending" && j.status !== "running") resolve(j); })
      .catch((e: unknown) => setError(messageOf(e)));
  });
  return { job, setJob, error, follow };
}

/** Focus a field once the dialog that holds it is visible (daisyUI hides the modal while it opens). */
function useFocusWhenShown(ref: { current: HTMLElement | null }) {
  useEffect(() => {
    let frames = 30;
    let id = 0;
    const focus = () => {
      const el = ref.current;
      el?.focus();
      if (el && document.activeElement !== el && frames-- > 0) id = requestAnimationFrame(focus);
    };
    focus();
    return () => cancelAnimationFrame(id);
  }, [ref]);
}

/** The restore step of the backups dialog: the server's dry run, then the volume's name typed. */
function RestoreStep({ target, backup, onBack, onDone }: { target: BackupsTarget; backup: VolumeBackupItem; onBack: () => void; onDone: (message: string) => void }) {
  const [safety, setSafety] = useState(true);
  const [plan, setPlan] = useState<RestorePlan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const { job, error: followError, follow } = useFollow();
  const params = { name: target.application, volume: target.volume, backup: backup.name };
  useEffect(() => {
    let current = true;
    setPlan(null);
    setError(null);
    client.request("preview_volume_restore", { params, query: { safetyBackup: safety } }).then(
      (p) => { if (current) setPlan(p.plan); },
      (e: unknown) => { if (current) setError(messageOf(e)); },
    );
    return () => { current = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target.application, target.volume, backup.name, safety]);
  const blocked = plan ? plan.blocked.length > 0 : true;
  const start = async () => {
    setBusy(true);
    setError(null);
    try {
      const accepted = await client.request("restore_volume_backup", { params, body: { confirm: typed, safetyBackup: safety }, idempotencyKey: idempotencyKey() });
      const final = await follow(accepted.jobId);
      if (final.status === "succeeded") {
        const next = plan?.recreates ? ` Deploy ${target.application} again to run its module on it.`
          : target.users.length ? ` Start ${target.users.join(", ")} again once the data is checked.` : "";
        onDone(`Volume ${target.volume} now holds the data from ${fmtTime(backup.takenAt)}.${next}`);
      }
    } catch (e) {
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  const running = !!job && (job.status === "pending" || job.status === "running");
  return (
    <div className="flex flex-col gap-3" data-testid="restore-step">
      {plan && (plan.recreates ? (
        <p className="text-sm" data-testid="restore-recreates">
          Incus no longer has this volume. The restore makes it again{plan.member ? <> on <span className="font-mono">{plan.member}</span></> : null} with the data from {fmtTime(backup.takenAt)}. Data written later is lost.
        </p>
      ) : <p className="text-sm">
        Data written since {fmtTime(backup.takenAt)} is replaced. {safety ? "Only the safety backup can bring it back." : "Nothing can bring it back."}
      </p>)}
      {!plan && !error && <p role="status" className="text-sm text-base-content/70">Checking what the restore replaces…</p>}
      {plan && (
        <>
          {plan.blocked.length > 0 && (
            <Notice tone="warn" title="It cannot run now" testId="restore-blocked">
              <ul className="list-disc pl-6">{plan.blocked.map((b) => <li key={b}>{sentence(b)}</li>)}</ul>
            </Notice>
          )}
          <div className="flex flex-col gap-1">
            <h4 className="text-sm font-semibold">What happens</h4>
            <ol className="list-decimal pl-6 text-sm" data-testid="restore-steps">{plan.steps.map((s) => <li key={s}>{s}</li>)}</ol>
          </div>
          {plan.snapshotsDeleted.length > 0 && (
            <p className="text-sm" data-testid="restore-snapshots">Snapshots deleted: <span className="font-mono">{plan.snapshotsDeleted.join(", ")}</span></p>
          )}
        </>
      )}
      {!plan?.recreates && (
        <label className="flex min-h-6 items-start gap-2 text-sm">
          <input type="checkbox" className="checkbox checkbox-sm mt-1" checked={safety} onChange={(e) => setSafety(e.target.checked)} disabled={busy || running} data-testid="restore-safety" />
          <span>Take a safety backup of the current data first</span>
        </label>
      )}
      <label className="flex flex-col gap-1 text-sm">
        <span>Type <strong className="font-mono">{target.volume}</strong> to confirm</span>
        <input className="input input-sm w-full font-mono" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} disabled={busy || running} data-testid="restore-confirm-input" />
      </label>
      {job && (
        <p className="flex flex-wrap items-center gap-2 text-sm" role="status" data-testid="restore-job">
          <JobStatus job={job} /> <span>Restore job</span> <a className="link" href={jobHref(job.id)}>Open the job</a>
          {job.lastError && <span className="w-full text-error">{sentence(job.lastError)}</span>}
        </p>
      )}
      {(error ?? followError) && <ErrorPanel message={sentence((error ?? followError)!)} testId="restore-error" />}
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-outline" onClick={onBack} disabled={busy && !job}>Back to backups</button>
        <button type="button" className="btn btn-sm btn-error" disabled={blocked || typed !== target.volume || busy || running} onClick={() => void start()} data-testid="restore-start">
          {busy || running ? "Restoring…" : "Restore volume"}
        </button>
      </div>
    </div>
  );
}

/** Deletes one backup copy. The volume it was taken from stays as it is. */
function DeleteStep({ target, backup, onBack, onDone }: { target: BackupsTarget; backup: VolumeBackupItem; onBack: () => void; onDone: (message: string) => void }) {
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  useFocusWhenShown(input);
  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await client.request("delete_volume_backup", {
        params: { name: target.application, volume: target.volume, backup: backup.name },
        query: { confirm: typed },
      });
      onDone(`Backup from ${fmtTime(backup.takenAt)} deleted. ${target.volume} is unchanged.`);
    } catch (e) {
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="flex flex-col gap-3" data-testid="delete-backup-step">
      <p className="text-sm">
        {backup.present === false
          ? "Incus no longer has this copy. Deleting it removes Apelora's record of it."
          : `This removes the copy in pool ${backup.pool}${backup.member ? ` on ${backup.member}` : ""}. ${target.volume} is unchanged, and nothing can bring this copy back.`}
      </p>
      {backup.beforeRestore && (
        <Notice tone="warn" testId="delete-backup-safety">This copy was taken just before a restore. Deleting it removes the way back to the data from before that restore.</Notice>
      )}
      <label className="flex flex-col gap-1 text-sm" htmlFor="delete-backup-name">
        <span>Type <strong className="font-mono">{backup.name}</strong> to confirm</span>
        <input ref={input} id="delete-backup-name" className="input input-sm w-full font-mono" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} disabled={busy} data-testid="delete-backup-input" />
      </label>
      {error && <ErrorPanel message={sentence(error)} testId="delete-backup-error" />}
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-outline" onClick={onBack} disabled={busy}>Back to backups</button>
        <button type="button" className="btn btn-sm btn-error" disabled={typed !== backup.name || busy} onClick={() => void remove()} data-testid="delete-backup-confirm">
          {busy ? "Deleting…" : "Delete backup"}
        </button>
      </div>
    </div>
  );
}

/** A volume's backups: back up now, restore from one, or delete one. */
export function BackupsDialog({ me, target, onClose, onChanged }: { me: WhoAmI | null; target: BackupsTarget | null; onClose: () => void; onChanged: () => void }) {
  const canOperate = can(me, "application.operate", "deploy");
  const canDelete = can(me, "application.delete", "deploy");
  // Sending a backup out of the cluster and bringing one back are permissions of their own.
  const canExportBackups = can(me, "volume.export", "deploy");
  const canImport = can(me, "volume.import", "deploy");
  const [list, setList] = useState<VolumeBackupList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [restoring, setRestoring] = useState<VolumeBackupItem | null>(null);
  const [removing, setRemoving] = useState<VolumeBackupItem | null>(null);
  const [exporting, setExporting] = useState<VolumeBackupItem | null>(null);
  const [importing, setImporting] = useState<VolumeExportItem | null>(null);
  const [exports, setExports] = useState<VolumeExportList | null>(null);
  const [exportsError, setExportsError] = useState<string | null>(null);
  const [round, setRound] = useState(0);
  const [busy, setBusy] = useState(false);
  const { job, setJob, follow } = useFollow();
  const last = useRef<BackupsTarget | null>(null);
  if (target) last.current = target;
  const shown = target ?? last.current;
  useEffect(() => { setNotice(null); setRestoring(null); setRemoving(null); setExporting(null); setImporting(null); setJob(null); }, [target, setJob]);
  useEffect(() => {
    if (!target) return;
    let current = true;
    setError(null);
    client.request("volume_backups", { params: { name: target.application, volume: target.volume } }).then(
      (l) => { if (current) setList(l); },
      (e: unknown) => { if (current) setError(messageOf(e)); },
    );
    // Exports have their own error: a failure to list them does not hide the backups.
    setExportsError(null);
    client.request("volume_exports", { params: { name: target.application, volume: target.volume } }).then(
      (l) => { if (current) setExports(l); },
      (e: unknown) => { if (current) setExportsError(messageOf(e)); },
    );
    return () => { current = false; };
  }, [target, round]);
  const backUp = async () => {
    if (!shown) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const accepted = await client.request("back_up_volume", { params: { name: shown.application, volume: shown.volume }, idempotencyKey: idempotencyKey() });
      const final = await follow(accepted.jobId);
      if (final.status === "succeeded") setNotice("Backup made.");
      setRound((r) => r + 1);
      onChanged();
    } catch (e) {
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  const items = list?.items ?? [];
  const canExport = canExportBackups && !!exports?.configured;
  const finished = (m: string) => { setRestoring(null); setRemoving(null); setExporting(null); setImporting(null); setNotice(m); setRound((r) => r + 1); onChanged(); };
  const title = restoring ? `Restore ${shown?.volume ?? ""} from a backup`
    : removing ? `Delete a backup of ${shown?.volume ?? ""}`
    : exporting ? `Export a backup of ${shown?.volume ?? ""}`
    : importing ? `Import an export of ${shown?.volume ?? ""}`
    : `Backups of ${shown?.volume ?? ""}`;
  return (
    <FormDialog open={!!target} title={title} onClose={onClose} testId="backups-dialog" wide>
      {!!target && shown && exporting ? (
        <ExportStep target={shown} backup={exporting} exports={exports} onBack={() => setExporting(null)} onDone={finished} />
      ) : !!target && shown && importing ? (
        <ImportStep target={shown} item={importing} onBack={() => setImporting(null)} onDone={finished} />
      ) : !!target && shown && restoring ? (
        <RestoreStep target={shown} backup={restoring} onBack={() => setRestoring(null)} onDone={(m) => { setRestoring(null); setNotice(m); setRound((r) => r + 1); onChanged(); }} />
      ) : !!target && shown && removing ? (
        <DeleteStep target={shown} backup={removing} onBack={() => setRemoving(null)} onDone={(m) => { setRemoving(null); setNotice(m); setRound((r) => r + 1); onChanged(); }} />
      ) : !!target && shown && (
        <>
          <p className="text-sm text-base-content/80">Copies in another pool, on another server where there is one, so they survive losing this server.</p>
          {list && !list.backupPool && <Notice tone="info" testId="backups-off">Backups are off: no backup pool is set. <DocsLink href={settingDoc("APELORA_BACKUP_POOL")}>Set a backup pool</DocsLink></Notice>}
          {list && (
            <p className="text-sm text-base-content/70" data-testid="backups-schedule">{scheduleText("Backups", list.schedules.backups)}{list.schedules.backups?.error ? `. Last run failed: ${list.schedules.backups.error}` : ""}</p>
          )}
          {notice && <p className="text-sm" role="status" data-testid="backups-notice">{notice}</p>}
          {job && job.kind === "volume.backup" && job.status !== "succeeded" && (
            <p className="flex flex-wrap items-center gap-2 text-sm" role="status"><JobStatus job={job} /> Backup job <a className="link" href={jobHref(job.id)}>Open the job</a>{job.lastError && <span className="w-full text-error">{sentence(job.lastError)}</span>}</p>
          )}
          {!list && !error && <p className="text-sm text-base-content/70" role="status">Reading backups…</p>}
          {list && (items.length === 0 ? <p className="text-sm text-base-content/70">No backups yet.</p> : (
            <TableFrame>
              <thead><tr><th>Taken</th><th className="max-sm:hidden">Where</th><th className="max-sm:hidden">Size</th>{(canOperate || canDelete || canExport) && <th><span className="sr-only">Actions</span></th>}</tr></thead>
              <tbody>
                {[...items].reverse().map((b) => (
                  <tr key={b.name} data-testid="backup-row">
                    <td>
                      {fmtTime(b.takenAt)}
                      <span className="block text-xs text-base-content/70">{backupKind(b)}{b.present === false ? ", not found in Incus" : ""}</span>
                      <span className="block font-mono text-xs text-base-content/60 sm:hidden">{b.pool}{b.member ? ` on ${b.member}` : ""}</span>
                    </td>
                    <td className="max-sm:hidden"><span className="font-mono text-xs">{b.name}</span><span className="block text-xs text-base-content/70">{b.pool}{b.member ? ` on ${b.member}` : ""}</span></td>
                    <td className="max-sm:hidden">{size(b.sizeMib)}</td>
                    {(canOperate || canDelete || canExport) && (
                      <td className="text-right">
                        <div className="flex flex-wrap justify-end gap-1">
                          {canOperate && <button type="button" className="btn btn-xs btn-ghost" aria-label={`Restore from the backup taken ${fmtTime(b.takenAt)}`} disabled={b.present === false || busy} onClick={() => { setNotice(null); setRestoring(b); }} data-testid="backup-restore">Restore…</button>}
                          {canExport && <button type="button" className="btn btn-xs btn-ghost" aria-label={`Export the backup taken ${fmtTime(b.takenAt)}`} disabled={b.present === false || busy} onClick={() => { setNotice(null); setExporting(b); }} data-testid="backup-export">Export…</button>}
                          {canDelete && <button type="button" className="btn btn-xs btn-ghost text-error" aria-label={`Delete the backup taken ${fmtTime(b.takenAt)}`} disabled={busy} onClick={() => { setNotice(null); setRemoving(b); }} data-testid="backup-delete">Delete…</button>}
                        </div>
                      </td>
                    )}
                  </tr>
                ))}
              </tbody>
            </TableFrame>
          ))}
          {error && <ErrorPanel message={sentence(error)} testId="backups-error" />}
          <ExportsList exports={exports} error={exportsError} canImport={canImport} canExport={canExport} onImport={(e) => { setNotice(null); setImporting(e); }} />
          <div className="modal-action mt-0">
            <button type="button" className="btn btn-sm btn-outline" onClick={onClose}>Close</button>
            {canOperate && list?.backupPool && (
              <button type="button" className="btn btn-sm btn-primary" disabled={busy} onClick={() => void backUp()} data-testid="backup-now">{busy ? "Backing up…" : "Back up now"}</button>
            )}
          </div>
        </>
      )}
    </FormDialog>
  );
}
