// SPDX-License-Identifier: AGPL-3.0-only
/** A question without an answer for this long is asked again. */
export const GIVE_UP_MS = 30_000;

/**
 * Asks again every `ms` while the page is visible, one question at a time: a server that needs
 * longer than `ms` gets fewer questions, not a queue of them. Returns what stops it.
 */
export function repeatWhileVisible(ask: () => Promise<unknown>, ms: number): () => void {
  let asked: number | null = null;
  const timer = setInterval(() => {
    if (document.visibilityState !== "visible" || (asked !== null && Date.now() - asked < GIVE_UP_MS)) return;
    const at = Date.now();
    asked = at;
    const answered = () => { if (asked === at) asked = null; };
    ask().then(answered, answered);
  }, ms);
  return () => clearInterval(timer);
}
