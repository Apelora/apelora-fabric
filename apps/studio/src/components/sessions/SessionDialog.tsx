import { useCallback, useRef, useState } from "react";
import type { SessionTicket } from "@apelora/api-client";
import { clientHint } from "@apelora/terminal";
import { TerminalScreen } from "@apelora/terminal/screen";

import { messageOf } from "../../features/deploy/api";
import { KIND_ACTION, KIND_LABEL, openSession, useSessions, type Target } from "../../features/sessions/sessions";
import { useModal } from "../chrome/useModal";
import { ApprovalFields } from "./ApprovalFields";

type Phase = "prepare" | "connecting" | "live" | "ended";

function Session({ target, onClose }: { target: Target; onClose: () => void }) {
  const [phase, setPhase] = useState<Phase>("prepare");
  const [ticket, setTicket] = useState<SessionTicket | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [approval, setApproval] = useState("");
  const [ended, setEnded] = useState<string | null>(null);
  const endSession = useRef<(() => void) | null>(null);
  // Ctrl+Shift+X in the terminal comes here: the first of the dialog's buttons.
  const actions = useRef<HTMLDivElement>(null);
  const leave = useCallback(() => actions.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus(), []);

  const begin = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      setTicket(await openSession(target, { cols: 100, rows: 30 }, approval.trim() || undefined));
      setPhase("connecting");
    } catch (e) {
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  }, [target, approval]);

  const connected = phase === "connecting" || phase === "live";
  // Escape belongs to the program in the terminal while it runs; the buttons end the session.
  const modal = useModal(onClose, { escape: !connected });
  const end = () => { endSession.current?.(); if (!connected) onClose(); };
  const mock = ticket?.provider === "mock";

  return (
    <dialog {...modal} className="modal modal-open" aria-labelledby="session-title" data-testid="session-dialog">
      <div className="modal-box flex max-h-[90vh] w-full max-w-4xl flex-col gap-3">
        <header className="flex flex-wrap items-center gap-2">
          <h2 id="session-title" className="text-base font-semibold">{KIND_LABEL[target.kind]} · <span className="font-mono text-sm">{target.instance}</span></h2>
          {mock && <span className="badge badge-warning badge-soft" data-testid="session-mock">Mock · no real instance</span>}
          {phase === "live" && <span className="badge badge-success badge-soft" data-testid="session-live">Connected</span>}
          {phase === "connecting" && <span className="badge badge-ghost" role="status">Connecting…</span>}
        </header>

        {phase === "prepare" && (
          <div className="flex flex-col gap-3 text-sm" data-testid="session-prepare">
            <ul className="list-disc space-y-1 pl-6 text-xs text-base-content/80">
              <li>{clientHint(target.kind) ?? "Runs inside the module through the control plane."}</li>
              <li>Idle and maximum session limits apply.</li>
              <li>Apelora logs session details. It does not record what you type or see.</li>
            </ul>
            {target.approvalRequired && (
              <ApprovalFields target={target} approval={approval} onApproval={setApproval} then="open the session" busy={busy} />
            )}
          </div>
        )}

        {phase !== "prepare" && (
          <>
            {ticket && (
              <TerminalScreen
                ticket={ticket}
                label={`${KIND_LABEL[target.kind]} of ${target.instance}`}
                endRef={endSession}
                onLive={() => setPhase("live")}
                onEnded={(message) => { setEnded(message); setPhase("ended"); }}
                onError={setError}
                onLeave={leave}
              />
            )}
            {ticket && phase === "live" && <p className="text-xs text-base-content/60">Ends after {Math.round(ticket.idleSecs / 60)} min without typing, and at {Math.round(ticket.maxSecs / 60)} min. Not recorded.</p>}
            {ended && <p role="status" className="rounded-box border border-base-300 bg-base-200 px-3 py-2 text-xs" data-testid="session-ended">{ended}</p>}
          </>
        )}

        {error && <p role="alert" className="rounded-box border border-error/50 bg-error/10 px-3 py-2 text-xs" data-testid="session-error">{error}</p>}

        <div ref={actions} className="modal-action mt-0">
          {phase === "prepare" ? (
            <>
              <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Cancel</button>
              <button type="button" className="btn btn-sm btn-primary" disabled={busy || (target.approvalRequired && !approval.trim())} onClick={() => void begin()} data-testid="session-open">{KIND_ACTION[target.kind]}</button>
            </>
          ) : connected ? (
            <button type="button" className="btn btn-sm" onClick={end} data-testid="session-end">End session</button>
          ) : (
            <button type="button" className="btn btn-sm btn-primary" onClick={onClose} data-testid="session-close">Close</button>
          )}
        </div>
      </div>
    </dialog>
  );
}

/** Mounted once per application page: shows the session the person chose from a menu or a table. */
export function SessionDialog() {
  const target = useSessions((s) => s.target);
  const close = useSessions((s) => s.close);
  if (!target) return null;
  return <Session key={`${target.instance}:${target.kind}`} target={target} onClose={close} />;
}
