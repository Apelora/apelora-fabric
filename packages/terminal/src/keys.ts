// SPDX-License-Identifier: AGPL-3.0-only
// The terminal takes every key the shell may need (Tab, Shift+Tab, Escape), so keyboard users get
// one documented combination that moves focus out of it to the dialog's buttons. Terminals send
// Ctrl+Shift+X as plain Ctrl+X, so the shell loses nothing it could tell apart.

/** The keys of the combination, in the order the dialogs show them. */
export const LEAVE_KEYS = ["Ctrl", "Shift", "X"] as const;

/** Whether a key event is the combination that leaves the terminal. */
export function isLeaveKey(e: Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "shiftKey" | "altKey" | "metaKey">): boolean {
  if (!e.ctrlKey || !e.shiftKey || e.altKey || e.metaKey) return false;
  const key = e.key.toLowerCase();
  if (key === "x") return true;
  // Some layouts report a control character or nothing usable with Ctrl held: fall back to the key's position.
  return !/^[\p{L}\p{N}]$/u.test(e.key) && e.code === "KeyX";
}
