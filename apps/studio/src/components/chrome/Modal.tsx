import { useId, type ReactNode } from "react";

import { useModal } from "./useModal";

/** Shared shell for dialogs: a real modal, titled, closes on Escape or backdrop click. */
export function Modal({ testId, title, hint, onClose, children, footer, size = "max-w-2xl" }: { testId: string; title: string; hint?: string; onClose: () => void; children: ReactNode; footer?: ReactNode; size?: string }) {
  const id = useId();
  const modal = useModal(onClose);
  return (
    <dialog {...modal} className="modal modal-open" data-testid={testId} aria-labelledby={id}>
      <div className={`modal-box flex max-h-[90vh] w-full ${size} flex-col p-0`}>
        <div className="border-b border-base-300 px-6 py-3">
          <h3 id={id} className="text-base font-semibold">{title}</h3>
          {hint && <p className="text-xs text-base-content/70">{hint}</p>}
        </div>
        <div className="scroll-cue min-h-0 flex-1 overflow-y-auto p-6">{children}</div>
        <div className="flex items-center justify-end gap-2 border-t border-base-300 px-6 py-3">
          {footer}
          <button type="button" className="btn btn-sm" data-testid={`${testId}-close`} onClick={onClose}>Close</button>
        </div>
      </div>
      <div className="modal-backdrop" onClick={onClose} />
    </dialog>
  );
}
