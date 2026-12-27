import { useEffect, useRef, useState } from "react";

import { messageOf } from "../../features/deploy/api";
import { ApiRequestError, ROOT_HINT, copyIn, copyOut, fileName, fileSize, pathProblem, useSessions, type FileTarget } from "../../features/sessions/sessions";
import { saveBlob } from "../../features/export/file";
import { useModal } from "../chrome/useModal";
import { ApprovalFields } from "./ApprovalFields";

type Direction = "in" | "out";
type Problem = { field: "file" | "path" | "approval" | "form"; message: string };

function Files({ target: chosen, onClose }: { target: FileTarget; onClose: () => void }) {
  const [root, setRoot] = useState(false);
  const target: FileTarget = root && chosen.root ? { ...chosen, ...chosen.root, kind: "root-terminal" } : chosen;
  const [direction, setDirection] = useState<Direction>("in");
  const [file, setFile] = useState<File | null>(null);
  const [path, setPath] = useState("");
  // The path follows the chosen file until the person writes one.
  const [own, setOwn] = useState(false);
  const [replace, setReplace] = useState(false);
  const [approval, setApproval] = useState("");
  const [round, setRound] = useState(0);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const running = useRef<AbortController | null>(null);
  // Closing the dialog stops the copy: an unfinished file never appears in the module.
  useEffect(() => () => running.current?.abort(), []);
  const modal = useModal(onClose);
  const most = fileSize(target.maxBytes);

  const fail = (p: Problem) => {
    setProblem(p);
    if (p.field !== "form") modal.ref.current?.querySelector<HTMLElement>(p.field === "approval" ? "[data-testid=approval-id]" : `[name=${p.field}]`)?.focus();
  };
  const edit = () => { setProblem(null); setDone(null); };
  const turn = (d: Direction) => { edit(); setDirection(d); if (!own) setPath(d === "in" && file ? `/tmp/${file.name}` : ""); };

  const copy = async () => {
    setDone(null);
    const where = path.trim();
    if (direction === "in" && !file) return fail({ field: "file", message: "Choose a file from this computer." });
    if (direction === "in" && file && file.size > target.maxBytes) return fail({ field: "file", message: `${file.name} has ${fileSize(file.size)}. A file may have at most ${most}.` });
    const wrong = pathProblem(where);
    if (wrong) return fail({ field: "path", message: wrong });
    if (target.approvalRequired && !approval.trim()) return fail({ field: "approval", message: "Ask for an approval first, or enter the id of one you have." });
    setBusy(true);
    setProblem(null);
    const stop = new AbortController();
    running.current = stop;
    try {
      if (direction === "in" && file) {
        const r = await copyIn(target, where, file, replace, approval.trim() || undefined, stop.signal);
        setDone(`Copied ${file.name} (${fileSize(r.bytes)}) to ${r.path}.`);
      } else {
        const blob = await copyOut(target, where, approval.trim() || undefined, stop.signal);
        saveBlob(fileName(where), blob);
        setDone(`Downloaded ${fileName(where)} (${fileSize(blob.size)}).`);
      }
      // An approval is for one copy: the next one asks again.
      setApproval("");
      setRound((n) => n + 1);
    } catch (e) {
      if (stop.signal.aborted) return setDone(direction === "in" ? "Copy stopped. An unfinished file does not appear in the module." : "Copy stopped. Nothing was saved on this computer.");
      const code = e instanceof ApiRequestError ? e.code : "";
      if (code === "file_exists") fail({ field: "path", message: `${where} exists already. Choose another path, or tick Replace.` });
      else fail({ field: code === "file_not_found" ? "path" : code === "approval_invalid" ? "approval" : "form", message: messageOf(e) });
    } finally {
      running.current = null;
      setBusy(false);
    }
  };

  const message = (field: Problem["field"]) => problem?.field === field && <p id={`files-${field}-problem`} role="alert" className="text-xs text-error" data-testid={`files-${field}-problem`}>{problem.message}</p>;
  const invalid = (field: Problem["field"]) => ({ "aria-invalid": problem?.field === field, "aria-describedby": problem?.field === field ? `files-${field}-problem` : undefined });

  return (
    <dialog {...modal} className="modal modal-open" aria-labelledby="files-title" data-testid="files-dialog">
      <form noValidate className="modal-box flex max-h-[90vh] w-full max-w-lg flex-col gap-4 text-sm" onSubmit={(e) => { e.preventDefault(); if (!busy) void copy(); }}>
        <header className="flex flex-wrap items-center gap-2">
          <h2 id="files-title" className="text-base font-semibold">Copy a file · <span className="font-mono text-sm">{target.instance}</span></h2>
          {target.mock && <span className="badge badge-warning badge-soft" data-testid="files-mock">Mock · no real instance</span>}
        </header>

        <fieldset className="flex flex-wrap gap-x-6 gap-y-2" disabled={busy}>
          <legend className="sr-only">Direction</legend>
          {(["in", "out"] as const).map((d) => (
            <label key={d} className="flex min-h-6 max-sm:min-h-11 items-center gap-2">
              <input type="radio" className="radio radio-sm" name="direction" checked={direction === d} onChange={() => turn(d)} data-testid={`files-${d}`} />
              {d === "in" ? "Into the module" : "Out of the module"}
            </label>
          ))}
        </fieldset>

        {direction === "in" && (
          <div className="flex flex-col gap-1">
            <label htmlFor="files-file" className="text-xs">File on this computer, at most {most}</label>
            <input id="files-file" name="file" type="file" className="file-input file-input-sm w-full" disabled={busy} {...invalid("file")} data-testid="files-file"
              onChange={(e) => { const f = e.target.files?.[0] ?? null; edit(); setFile(f); if (!own) setPath(f ? `/tmp/${f.name}` : ""); }} />
            {message("file")}
          </div>
        )}

        <div className="flex flex-col gap-1">
          <label htmlFor="files-path" className="text-xs">{direction === "in" ? "Path it gets in the module" : `Path in the module, a file of at most ${most}`}</label>
          <input id="files-path" name="path" className={`input input-sm w-full font-mono ${problem?.field === "path" ? "input-error" : ""}`} value={path} disabled={busy} maxLength={1024} autoComplete="off" spellCheck={false} placeholder={direction === "in" ? "/tmp/settings.conf" : "/var/log/app.log"} {...invalid("path")} data-testid="files-path"
            onChange={(e) => { edit(); setPath(e.target.value); setOwn(e.target.value !== ""); }} />
          {message("path")}
          {direction === "in" && (
            <label className="mt-1 flex min-h-6 max-sm:min-h-11 items-center gap-2 text-xs">
              <input type="checkbox" className="checkbox checkbox-xs" checked={replace} disabled={busy} onChange={(e) => { edit(); setReplace(e.target.checked); }} data-testid="files-replace" />
              Replace a file that is there already
            </label>
          )}
        </div>

        {chosen.root && (
          <label className="flex min-h-6 max-sm:min-h-11 items-start gap-2 text-xs">
            {/* An approval is for one of the two: the other needs its own. */}
            <input type="checkbox" className="checkbox checkbox-xs" checked={root} disabled={busy} onChange={(e) => { edit(); setRoot(e.target.checked); setApproval(""); setRound((n) => n + 1); }} data-testid="files-root" />
            <span>Copy as root<span className="block text-base-content/70">{ROOT_HINT}</span></span>
          </label>
        )}

        <p className="text-xs text-base-content/70">A copy has the same rights as a terminal in this module. Apelora records who copied which file, never what is in it.</p>

        {target.approvalRequired && (
          <div className="flex flex-col gap-1">
            <ApprovalFields key={round} target={target} approval={approval} onApproval={(id) => { edit(); setApproval(id); }} then="copy the file" busy={busy} />
            {message("approval")}
          </div>
        )}

        {problem?.field === "form" && <p role="alert" className="rounded-box border border-error/50 bg-error/10 px-3 py-2 text-xs" data-testid="files-error">{problem.message}</p>}
        {done && <p role="status" className="wrap-anywhere rounded-box border border-base-300 bg-base-200 px-3 py-2 text-xs" data-testid="files-done">{done}</p>}

        <div className="modal-action mt-0">
          <button type="button" className="btn btn-sm btn-ghost" onClick={() => (busy ? running.current?.abort() : onClose())} data-testid="files-close">{busy ? "Stop" : "Close"}</button>
          <button type="submit" className="btn btn-sm btn-primary" disabled={busy} data-testid="files-copy">
            {busy && <span className="loading loading-spinner loading-xs" aria-hidden="true" />}
            {direction === "in" ? "Copy into the module" : "Download the file"}
          </button>
        </div>
      </form>
    </dialog>
  );
}

/** Mounted once per application page: copies files into and out of the instance the person chose. */
export function FileDialog() {
  const target = useSessions((s) => s.files);
  const close = useSessions((s) => s.close);
  return target ? <Files key={target.instance} target={target} onClose={close} /> : null;
}
