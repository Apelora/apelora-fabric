import { useState } from "react";

import { messageOf } from "../../features/deploy/api";
import { requestApproval, type Place } from "../../features/sessions/sessions";

/**
 * The approval production asks for before a session or a file copy: ask another person, and the
 * approval's id. `then` says what to do once it is approved.
 */
export function ApprovalFields({ target, approval, onApproval, then, busy }: { target: Place; approval: string; onApproval: (id: string) => void; then: string; busy: boolean }) {
  const [reason, setReason] = useState("");
  const [asking, setAsking] = useState(false);
  const [asked, setAsked] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const ask = async () => {
    setAsking(true);
    setError(null);
    try {
      const id = await requestApproval(target, reason.trim());
      onApproval(id);
      setAsked(id);
    } catch (e) {
      setError(messageOf(e));
    } finally {
      setAsking(false);
    }
  };
  return (
    <fieldset className="flex flex-col gap-2 rounded-box border border-warning/50 bg-warning/10 p-3" data-testid="session-approval">
      <legend className="px-1 text-xs font-medium">Another person must approve this first</legend>
      <p className="text-xs">{target.app} runs in a production environment. Ask an administrator or owner of its project or organization to approve the request, then {then} with the approval.</p>
      {/* An id that was asked for here and is still in the field; without it, one can ask again. */}
      {asked === null || asked !== approval ? (
        <div className="flex flex-col gap-2 sm:flex-row sm:items-end">
          <label className="form-control flex-1 text-xs">
            <span className="mb-1 block">Why do you need access?</span>
            {/* Enter here asks for the approval; it does not send a form around these fields. */}
            <input className="input input-sm w-full" value={reason} maxLength={300} onChange={(e) => setReason(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing) { e.preventDefault(); if (!asking && reason.trim().length >= 3) void ask(); } }} data-testid="approval-reason" />
          </label>
          <button type="button" className="btn btn-sm" disabled={busy || asking || reason.trim().length < 3} onClick={() => void ask()} data-testid="approval-request">Request approval</button>
        </div>
      ) : (
        <div className="flex items-end justify-between gap-2">
          <p className="text-xs" role="status" data-testid="approval-asked">Requested. Once it is approved, {then}.</p>
          <button type="button" className="btn btn-sm btn-ghost shrink-0" disabled={busy} onClick={() => { setAsked(null); onApproval(""); }} data-testid="approval-again">Ask again</button>
        </div>
      )}
      <label className="form-control text-xs">
        <span className="mb-1 block">Approval id</span>
        <input className="input input-sm w-full font-mono" value={approval} onChange={(e) => onApproval(e.target.value)} data-testid="approval-id" autoComplete="off" />
      </label>
      {error && <p role="alert" className="text-xs text-error" data-testid="approval-error">{error}</p>}
    </fieldset>
  );
}
