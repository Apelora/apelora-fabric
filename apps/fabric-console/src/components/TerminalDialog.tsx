// SPDX-License-Identifier: AGPL-3.0-only
import { Suspense, lazy, useEffect, useState } from "react";

import { FormDialog } from "./ui";

/** The instance a session is opened into: an Apelora instance of one application. */
export interface TerminalTarget {
  application: string;
  instance: string;
}

// The terminal emulator is large and only needed once someone opens a session.
const TerminalSession = lazy(() => import("./TerminalSession").then((m) => ({ default: m.TerminalSession })));

/** Shown while the terminal code loads, so the button always answers at once. */
function Opening({ onClose }: { onClose: () => void }) {
  return (
    <FormDialog open title="Opening the terminal" onClose={onClose} testId="session-loading">
      <p role="status" className="flex items-center gap-2 text-sm text-base-content/70"><span className="loading loading-spinner loading-sm" aria-hidden="true" />Loading…</p>
      <div className="modal-action mt-0">
        <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Cancel</button>
      </div>
    </FormDialog>
  );
}

/** The loading dialog, then the session dialog; when both are gone, focus goes back to what opened them. */
function Open({ target, onClose, onAuth }: { target: TerminalTarget; onClose: () => void; onAuth: (message: string) => void }) {
  // Read at the first render, before a dialog takes focus (React's development double mount keeps it).
  const [opener] = useState(() => (document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null));
  // Cleanup runs after the dialogs have left the page, when the opener is no longer inert.
  useEffect(() => () => { if (opener?.isConnected) opener.focus({ preventScroll: true }); }, [opener]);
  return (
    <Suspense fallback={<Opening onClose={onClose} />}>
      <TerminalSession target={target} onClose={onClose} onAuth={onAuth} />
    </Suspense>
  );
}

/**
 * A terminal (or PowerShell) session into one instance, brokered by the control plane: the same
 * sessions the Studio opens. Mount it anywhere an instance is shown (lists, a detail page) and
 * pass the instance as `target`; `null` renders nothing. The control plane decides everything
 * (permission, approval in production, ticket, origin, limits); the dialog shows its answers.
 * The dialogs are real modals: the page behind is inert, and focus returns to the opener.
 */
export function TerminalDialog({ target, onClose, onAuth }: { target: TerminalTarget | null; onClose: () => void; onAuth: (message: string) => void }) {
  if (!target) return null;
  return <Open key={`${target.application}/${target.instance}`} target={target} onClose={onClose} onAuth={onAuth} />;
}
