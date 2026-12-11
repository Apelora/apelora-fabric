import type { KeyboardEvent } from "react";

/** The one tab stop of a radio group or tab list: the chosen item, or the first when none is chosen. */
export const tabStop = (index: number, chosen: number): 0 | -1 => (index === Math.max(0, chosen) ? 0 : -1);

/**
 * Arrow keys for a radio group or a tab list built from buttons; put it on the container's
 * `onKeyDown`, and give each item `tabIndex={tabStop(i, chosen)}` so Tab enters the group once.
 * Moving chooses, as native radios and automatic tabs do: Left and Right (and Up and Down in a
 * radio group) go to the previous and next item, wrapping; Home and End to the ends. The key never
 * reaches the canvas shortcuts behind, which would otherwise nudge the selected module.
 */
export function moveChoice(e: KeyboardEvent<HTMLElement>) {
  const item = e.target as HTMLElement;
  const role = item.getAttribute("role");
  if (role !== "radio" && role !== "tab") return;
  const items = [...e.currentTarget.querySelectorAll<HTMLElement>(`[role="${role}"]:not(:disabled)`)];
  const i = items.indexOf(item);
  const n = items.length;
  const vertical = role === "radio";
  const forward = e.key === "ArrowRight" || (vertical && e.key === "ArrowDown");
  const back = e.key === "ArrowLeft" || (vertical && e.key === "ArrowUp");
  const next = forward ? (i + 1) % n : back ? (i - 1 + n) % n : e.key === "Home" ? 0 : e.key === "End" ? n - 1 : -1;
  if (i < 0 || next < 0) return;
  e.preventDefault();
  e.stopPropagation();
  items[next]!.focus();
  items[next]!.click();
}
