import { useEffect, useRef, useState, type KeyboardEvent, type SyntheticEvent } from "react";

/** The focused control, if any: read before a dialog takes the focus. */
const focused = () => (document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null);

/**
 * Puts focus back on the control that was focused when the calling component mounted, once it
 * unmounts. Use it around content that swaps one dialog for another (a loading dialog, then the
 * real one) so focus returns to the original opener, not to a button that is gone.
 */
export function useReturnFocus() {
  // Read at the first render, before any dialog takes focus (React's development double mount keeps it).
  const [opener] = useState(focused);
  // Cleanup runs after the dialog has left the page, when the opener is no longer inert.
  useEffect(() => () => { if (opener?.isConnected) opener.focus({ preventScroll: true }); }, [opener]);
}

/**
 * Makes the component's `<dialog>` a real modal for as long as the component is mounted: it opens
 * with `showModal()`, so the page behind is inert, Tab stays inside and keys never reach the canvas; Escape calls `onClose`
 * (unless `escape` is false, for a dialog that needs an answer); and when it unmounts, focus goes
 * back to the control that opened it. Spread the result on the `<dialog className="modal modal-open">`.
 * Render the component only while the dialog is open, so the `<dialog>` exists when it mounts.
 *
 * `modal-open` stays on the element so it is visible from its first frame: daisyUI keeps a modal
 * `visibility: hidden` while it fades in, and a hidden element cannot take the initial focus.
 */
export function useModal(onClose: () => void, { escape = true }: { escape?: boolean } = {}) {
  const ref = useRef<HTMLDialogElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  const closes = useRef(escape);
  closes.current = escape;
  useReturnFocus();
  useEffect(() => {
    const d = ref.current;
    if (d && !d.open && d.isConnected) d.showModal();
  }, []);
  return {
    ref,
    onCancel: (e: SyntheticEvent<HTMLDialogElement>) => { e.preventDefault(); if (closes.current) close.current(); },
    // Keys pressed in the dialog are for the dialog only: the canvas shortcuts (undo, delete), the
    // properties window's Escape and the other listeners behind it never see them. Escape still
    // reaches the browser, which asks the dialog to close.
    onKeyDown: (e: KeyboardEvent<HTMLDialogElement>) => e.stopPropagation(),
  };
}
