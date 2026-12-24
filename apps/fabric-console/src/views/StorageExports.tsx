import { useCallback, useEffect, useId, useRef, useState, type FormEvent, type RefObject } from "react";

import type { ApprovalDto, Job, VolumeBackupItem, VolumeExportItem, VolumeExportList } from "@apelora/api-client";

import { plural } from "@apelora/assembly-model";

import { JobStatus } from "../components/jobs";
import { Badge, DocsLink, ErrorPanel, Ident, LearnMore, MissingNote, TableFrame, sentence, useMissing, type Tone } from "../components/ui";
import { client, followJob, idempotencyKey, messageOf } from "../lib/api";
import { DOCS } from "../lib/docs";
import { actorRef, fmtDate, fmtTime } from "../lib/identity";
import { jobHref } from "../lib/routes";

/** The volume the backups dialog is about. */
export type ExportTarget = { application: string; volume: string };

const RESTORE_DOC = `${DOCS.volumes}#restore-from-an-export`;
const SETUP_DOC = `${DOCS.volumes}#export-backups-to-your-organisations-storage`;

/** The name a person types to import an export: the last part of its file. */
export const exportFileName = (e: VolumeExportItem): string => e.file.split("/").pop() ?? e.file;

/** Where an export is, in words: the directory, or the bucket and until when it cannot be changed. */
export function exportPlace(e: VolumeExportItem): string {
  if (e.target === "object-store") {
    if (!e.bucket) return "In the object store";
    return `In bucket ${e.bucket}${e.retainUntil ? `, write-once until ${fmtDate(e.retainUntil)}` : ""}`;
  }
  return e.prunedAt ? `Removed from the export directory ${fmtDate(e.prunedAt)}` : "In the export directory";
}

/** The day a new export to an object store stays write-once until, about; `null` for a directory. */
export function retainedUntilFor(days: number | null | undefined, now = Date.now()): string | null {
  if (!days) return null;
  return new Date(now + days * 86_400_000).toLocaleDateString();
}

/** The server refused for want of another person's approval (`409 approval_required`). */
export const needsApproval = (e: unknown): boolean =>
  !!e && typeof e === "object" && "code" in e && (e as { code?: unknown }).code === "approval_required";

/** The permission and target an approval must name, read from the server's `approval_required` message. */
export function approvalAsk(message: string): { permission: string; target: string } | null {
  const m = /^(\S+) on (\S+) needs another person's approval/.exec(message);
  return m?.[1] && m[2] ? { permission: m[1], target: m[2] } : null;
}

/**
 * The caller's newest request for exactly this action and target. People who may approve also see
 * other people's open requests, and an approval works only for the person who asked.
 */
export function latestRequest(items: ApprovalDto[], action: string, target: string, requester: string): ApprovalDto | null {
  const mine = items.filter((a) => a.action === action && a.target === target && a.requester === requester).sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  return mine[0] ?? null;
}

/** A request that can still be used: waiting for a decision, or approved, and not expired. */
export const usableRequest = (a: ApprovalDto | null, now = Date.now()): boolean =>
  !!a && (a.state === "pending" || a.state === "approved") && Date.parse(a.expiresAt) > now;

/** The approval a step sends: the caller's own, approved and not yet expired. */
export const approvedId = (a: ApprovalDto | null, now = Date.now()): string | null => (a && a.state === "approved" && usableRequest(a, now) ? a.id : null);

const REQUEST_STATE: Record<string, { tone: Tone; label: string }> = {
  pending: { tone: "warn", label: "Waiting for approval" },
  approved: { tone: "ok", label: "Approved" },
  rejected: { tone: "error", label: "Rejected" },
  cancelled: { tone: "neutral", label: "Cancelled" },
  consumed: { tone: "neutral", label: "Used" },
};
const POLL_MS = 5_000;

/** Follows one job, showing each state; returns the last state seen. */
function useJob() {
  const [job, setJob] = useState<Job | null>(null);
  const follow = (id: string) => followJob(id, setJob);
  return { job, follow };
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

/**
 * Another person approves first, where a policy asks (the server said `approval_required`).
 * Requests the approval here, for exactly the action and target the server named, shows its state
 * as it changes, and hands the approved id to the step, which sends it with its request.
 */
function ApprovalRequest({ message, verb, onChange, field, disabled }: { message: string; verb: string; onChange: (r: ApprovalDto | null) => void; field: RefObject<HTMLInputElement | null>; disabled: boolean }) {
  const ask = approvalAsk(message);
  const [request, setRequest] = useState<ApprovalDto | null | undefined>(undefined);
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const reasonId = useId();

  // Who the caller is, as approvals name requesters (asked once).
  const self = useRef<Promise<string> | null>(null);
  const action = ask?.permission;
  const on = ask?.target;
  const check = useCallback(async () => {
    if (!action || !on) return;
    try {
      self.current ??= client.get("whoami").then(actorRef);
      const [{ items }, me] = await Promise.all([client.get("approvals"), self.current]);
      setRequest(latestRequest(items, action, on, me));
      setError(null);
    } catch (e) {
      self.current = null;
      setError(messageOf(e));
      setRequest((r) => r ?? null);
    }
  }, [action, on]);
  useEffect(() => { void check(); }, [check]);
  // A waiting request is checked again while the page is visible, so the approval shows up on its own.
  const pending = request?.state === "pending";
  useEffect(() => {
    if (!pending) return;
    const id = setInterval(() => { if (document.visibilityState === "visible") void check(); }, POLL_MS);
    return () => clearInterval(id);
  }, [pending, check]);
  useEffect(() => { onChange(request ?? null); }, [request, onChange]);

  const submit = async () => {
    if (!ask) return;
    setBusy(true);
    setError(null);
    try {
      setRequest(await client.request("request_approval", { body: { action: ask.permission, target: ask.target, reason: reason.trim() } }));
    } catch (e) {
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };

  const live = usableRequest(request ?? null) ? request! : null;
  const asking = request !== undefined && !live;
  // The reason is asked for once the caller's requests are read and none can be used.
  useEffect(() => { if (asking) field.current?.focus(); }, [asking, field]);

  if (!ask) {
    return (
      <div className="flex flex-col gap-2 rounded-box border border-warning/50 p-3 text-sm" data-testid="export-approval">
        <p className="font-medium">Another person must approve this first</p>
        <p>{sentence(message)}</p>
      </div>
    );
  }
  const state = request ? REQUEST_STATE[request.state] ?? { tone: "neutral" as Tone, label: request.state } : null;
  return (
    <fieldset className="flex flex-col gap-3 rounded-box border border-warning/50 p-3 text-sm" data-testid="export-approval">
      <legend className="-ms-1 px-1 font-medium">Approval needed</legend>
      <p>A policy asks another person to approve this first: someone who may approve for this application, not you.</p>
      <p className="text-xs text-base-content/70">
        Request: <code>{ask.permission}</code> on <code className="break-all">{ask.target}</code>
      </p>
      {request === undefined && <p role="status" className="text-base-content/60">Checking your requests…</p>}
      {request && state && (
        <div className="flex flex-col gap-1" role="status" data-testid="export-approval-state" data-state={request.state}>
          <span className="flex flex-wrap items-center gap-2"><Badge tone={state.tone}>{state.label}</Badge><span className="text-base-content/70">requested {fmtTime(request.createdAt)}</span></span>
          {live?.state === "approved" && <span>{sentence(verb)} before {fmtTime(live.expiresAt)}. The approval works once.</span>}
          {request.state === "rejected" && <span>It was rejected. You can ask again with more detail.</span>}
          {!live && request.state !== "rejected" && <span>It can no longer be used. Ask again.</span>}
        </div>
      )}
      {asking && (
        <div className="flex flex-col gap-2 sm:flex-row sm:items-end">
          <div className="flex flex-1 flex-col gap-1">
            <label htmlFor={reasonId}>Why is it needed?</label>
            <input ref={field} id={reasonId} className="input input-sm w-full" value={reason} maxLength={300} onChange={(e) => setReason(e.target.value)} autoComplete="off" disabled={disabled || busy} data-testid="export-approval-reason" />
          </div>
          <button type="button" className="btn btn-sm btn-outline" disabled={disabled || busy || reason.trim().length < 3} onClick={() => void submit()} data-testid="export-approval-request">{busy ? "Requesting…" : "Request approval"}</button>
        </div>
      )}
      {pending && <button type="button" className="btn btn-xs btn-ghost self-start" onClick={() => void check()} data-testid="export-approval-check">Check now</button>}
      {error && <ErrorPanel message={sentence(error)} testId="export-approval-error" />}
    </fieldset>
  );
}

/** What is still missing before a step that needs an approval can go ahead. */
export function approvalMissing(needed: boolean, request: ApprovalDto | null, now = Date.now()): string | null {
  if (!needed || approvedId(request, now)) return null;
  return request?.state === "pending" && usableRequest(request, now) ? "Wait until another person approves the request." : "Request an approval first.";
}

function JobLine({ job, what }: { job: Job; what: string }) {
  return (
    <p className="flex flex-wrap items-center gap-2 text-sm" role="status" data-testid="export-job">
      <JobStatus job={job} /> <span>{what}</span> <a className="link" href={jobHref(job.id)}>Open the job</a>
      {job.lastError && <span className="w-full text-error">{sentence(job.lastError)}</span>}
    </p>
  );
}

/**
 * The export step of the backups dialog: says where the backup goes and that nothing changes, then
 * queues a `volume.export` job and follows it. Where a policy asks, the server refuses until an
 * approval id is given.
 */
export function ExportStep({ target, backup, exports, onBack, onDone }: { target: ExportTarget; backup: VolumeBackupItem; exports: VolumeExportList | null; onBack: () => void; onDone: (message: string) => void }) {
  const [approval, setApproval] = useState<string | null>(null);
  const [request, setRequest] = useState<ApprovalDto | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { job, follow } = useJob();
  const field = useRef<HTMLInputElement>(null);
  const start = useRef<HTMLButtonElement>(null);
  useFocusWhenShown(start);
  const missing = useMissing([approvalMissing(approval !== null, request)]);
  const until = retainedUntilFor(exports?.retainDays);
  const where = exports?.target === "object-store"
    ? `It goes to the object store, where nobody can delete or change it until ${until ? `about ${until}` : "its retention ends"}.`
    : "It goes to your organization's export directory.";
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!missing.check()) { field.current?.focus(); return; }
    setBusy(true);
    setError(null);
    try {
      const accepted = await client.request("export_volume_backup", {
        params: { name: target.application, volume: target.volume, backup: backup.name },
        idempotencyKey: idempotencyKey(),
        approvalId: approvedId(request) ?? undefined,
      });
      const final = await follow(accepted.jobId);
      if (final.status === "succeeded") onDone(`Backup from ${fmtTime(backup.takenAt)} exported. It is listed under Exports.`);
    } catch (err) {
      if (needsApproval(err)) { setApproval(messageOf(err)); missing.reset(); }
      else setError(messageOf(err));
    } finally {
      setBusy(false);
    }
  };
  const running = !!job && (job.status === "pending" || job.status === "running");
  return (
    <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)} data-testid="export-step">
      <p className="text-sm">
        The backup from {fmtTime(backup.takenAt)} is encrypted to your organization's keys. {where} The volume and the backup do not change.
      </p>
      <LearnMore summary="Who can read an export">
        <p>Only someone who holds your organization's private key. Apelora never has it, so it cannot read the export either, and neither can anyone who only has the storage.</p>
        <p><DocsLink href={SETUP_DOC}>How exports are set up</DocsLink></p>
      </LearnMore>
      {approval !== null && <ApprovalRequest message={approval} verb="export the backup" onChange={setRequest} field={field} disabled={busy || running} />}
      {job && <JobLine job={job} what="Export job" />}
      {error && <ErrorPanel message={sentence(error)} testId="export-error" />}
      <MissingNote items={missing.items} testId="export-missing" />
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-ghost" onClick={onBack} disabled={busy && !job}>Back to backups</button>
        <button ref={start} type="submit" className="btn btn-sm btn-primary" disabled={busy || running} data-testid="export-start">
          {busy || running ? "Exporting…" : "Export backup"}
        </button>
      </div>
    </form>
  );
}

/**
 * The import step: what to do before (download, decrypt where the key is, copy to the worker), the
 * file name typed, then a `volume.import` job that makes a new backup of the volume from it.
 */
export function ImportStep({ target, item, onBack, onDone }: { target: ExportTarget; item: VolumeExportItem; onBack: () => void; onDone: (message: string) => void }) {
  const name = exportFileName(item);
  const [typed, setTyped] = useState("");
  const [approval, setApproval] = useState<string | null>(null);
  const [request, setRequest] = useState<ApprovalDto | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { job, follow } = useJob();
  const input = useRef<HTMLInputElement>(null);
  const field = useRef<HTMLInputElement>(null);
  useFocusWhenShown(input);
  const missing = useMissing([
    typed !== name && "Type the file name exactly as shown.",
    approvalMissing(approval !== null, request),
  ]);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!missing.check()) { (typed !== name ? input : field).current?.focus(); return; }
    setBusy(true);
    setError(null);
    try {
      const accepted = await client.request("import_volume_export", {
        params: { name: target.application, volume: target.volume, export: item.id },
        body: { confirm: typed },
        idempotencyKey: idempotencyKey(),
        approvalId: approvedId(request) ?? undefined,
      });
      const final = await follow(accepted.jobId);
      if (final.status === "succeeded") onDone(`Export imported as a new backup of ${target.volume}, dated ${fmtTime(item.backupTakenAt)}. Restore the volume from it with its Restore… button.`);
    } catch (err) {
      if (needsApproval(err)) { setApproval(messageOf(err)); missing.reset(); }
      else setError(messageOf(err));
    } finally {
      setBusy(false);
    }
  };
  const running = !!job && (job.status === "pending" || job.status === "running");
  return (
    <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)} data-testid="import-step">
      <p className="text-sm">
        The export from {fmtTime(item.exportedAt)} comes back as a new backup of {target.volume}, with the data from {fmtTime(item.backupTakenAt)}. The volume does not change until you restore from it.
      </p>
      <LearnMore summary="Before you import" testId="import-before">
        <ol className="list-decimal pl-6">
          {item.target === "object-store" && <li>Download version <span className="break-all font-mono text-xs">{item.versionId ?? "—"}</span> of the export from bucket {item.bucket ?? "—"}, with its checksum file.</li>}
          <li>Decrypt it on the machine that holds your organization's private key. Its SHA-256 must be <span className="break-all font-mono text-xs">{item.archiveSha256}</span>.</li>
          <li>Copy the decrypted file, named <span className="break-all font-mono text-xs">{name.replace(/\.age$/, "")}</span>, into the import folder of the server that runs the worker, readable by the worker only.</li>
          <li>Import it here, then restore the volume from the new backup.</li>
        </ol>
        <p><DocsLink href={RESTORE_DOC}>Restore from an export, step by step</DocsLink></p>
      </LearnMore>
      <label className="flex flex-col gap-1 text-sm" htmlFor="import-confirm">
        <span>Type <strong className="break-words font-mono"><Ident text={name} /></strong> to confirm</span>
        <input ref={input} id="import-confirm" className="input input-sm w-full font-mono" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} disabled={busy || running} data-testid="import-confirm-input" />
      </label>
      {approval !== null && <ApprovalRequest message={approval} verb="import the export" onChange={setRequest} field={field} disabled={busy || running} />}
      {job && <JobLine job={job} what="Import job" />}
      {error && <ErrorPanel message={sentence(error)} testId="import-error" />}
      <MissingNote items={missing.items} testId="import-missing" />
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-ghost" onClick={onBack} disabled={busy && !job}>Back to backups</button>
        <button type="submit" className="btn btn-sm btn-primary" disabled={busy || running} data-testid="import-start">
          {busy || running ? "Importing…" : "Import export"}
        </button>
      </div>
    </form>
  );
}

/** The volume's exports, newest first, under its backups; an import starts from a row. */
export function ExportsList({ exports, error, canImport, canExport, onImport }: { exports: VolumeExportList | null; error: string | null; canImport: boolean; canExport: boolean; onImport: (e: VolumeExportItem) => void }) {
  const items = exports ? [...exports.items].reverse() : [];
  return (
    <section className="flex flex-col gap-2" aria-labelledby="exports-heading" data-testid="exports">
      <h3 id="exports-heading" className="text-sm font-semibold">
        Exports{exports && exports.items.length > 0 ? <span className="font-normal text-base-content/70"> ({plural(exports.items.length, "export")})</span> : null}
      </h3>
      {error && <ErrorPanel message={sentence(error)} testId="exports-error" />}
      {!exports && !error && <p className="text-sm text-base-content/70" role="status">Reading exports…</p>}
      {exports && !exports.configured && (
        <p className="text-sm text-base-content/70" data-testid="exports-off">
          Exports are off: whoever runs Apelora chooses where they go. <DocsLink href={SETUP_DOC}>Set up exports</DocsLink>
        </p>
      )}
      {exports && exports.configured && (
        <p className="text-sm text-base-content/80" data-testid="exports-intro">
          Encrypted copies outside the cluster that only your organization's key opens{exports.target === "object-store" && exports.retainDays ? `, each kept write-once for ${plural(exports.retainDays, "day")}` : ""}.
        </p>
      )}
      {exports && exports.items.length > 0 && (
        <TableFrame label="Exports">
          <thead><tr><th>Exported</th><th className="max-sm:hidden">Where</th>{canImport && <th><span className="sr-only">Actions</span></th>}</tr></thead>
          <tbody>
            {items.map((e) => (
              <tr key={e.id} data-testid="export-row">
                <td className="align-top">
                  {fmtTime(e.exportedAt)}
                  <span className="block text-xs text-base-content/70">Data from {fmtTime(e.backupTakenAt)}{e.scheduled ? ", after a scheduled backup" : ""}</span>
                  <span className="block text-xs text-base-content/70 sm:hidden">{exportPlace(e)}</span>
                  <span className="block font-mono text-xs text-base-content/70 break-words"><Ident text={exportFileName(e)} /></span>
                </td>
                <td className="align-top text-sm max-sm:hidden" data-testid="export-where">{exportPlace(e)}</td>
                {canImport && (
                  <td className="align-top text-right">
                    {!e.prunedAt && (
                      <button type="button" className="btn btn-xs btn-ghost whitespace-nowrap" aria-label={`Import the export from ${fmtTime(e.exportedAt)}`} onClick={() => onImport(e)} data-testid="export-import">Import…</button>
                    )}
                  </td>
                )}
              </tr>
            ))}
          </tbody>
        </TableFrame>
      )}
      {exports && exports.configured && exports.items.length === 0 && <p className="text-sm text-base-content/70" data-testid="exports-none">No exports yet.{canExport ? " Export a backup with Export… on its row above." : ""}</p>}
      {exports && exports.items.length > 0 && (
        <p className="text-sm"><DocsLink href={RESTORE_DOC}>How to restore from an export</DocsLink></p>
      )}
    </section>
  );
}
