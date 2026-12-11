// SPDX-License-Identifier: AGPL-3.0-only
import { describe, expect, it } from "vitest";

import { LEAVE_KEYS, isLeaveKey } from "./keys";

const key = (over: Partial<KeyboardEvent>) => ({ key: "x", code: "KeyX", ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...over }) as KeyboardEvent;

describe("leaving the terminal from the keyboard", () => {
  it("Ctrl+Shift+X leaves; the shell keeps Tab, Escape and Ctrl+X", () => {
    expect(isLeaveKey(key({ key: "X", ctrlKey: true, shiftKey: true }))).toBe(true);
    expect(isLeaveKey(key({ key: "x", ctrlKey: true, shiftKey: true }))).toBe(true);
    expect(isLeaveKey(key({ ctrlKey: true }))).toBe(false);
    expect(isLeaveKey(key({ key: "Tab", code: "Tab" }))).toBe(false);
    expect(isLeaveKey(key({ key: "Tab", code: "Tab", shiftKey: true }))).toBe(false);
    expect(isLeaveKey(key({ key: "Escape", code: "Escape" }))).toBe(false);
  });

  it("other modifiers do not count, so the combination never steals another shortcut", () => {
    expect(isLeaveKey(key({ key: "X", ctrlKey: true, shiftKey: true, altKey: true }))).toBe(false);
    expect(isLeaveKey(key({ key: "X", ctrlKey: true, shiftKey: true, metaKey: true }))).toBe(false);
    expect(isLeaveKey(key({ key: "X", shiftKey: true, metaKey: true }))).toBe(false);
  });

  it("works on layouts where the key reports the physical position only", () => {
    expect(isLeaveKey(key({ key: "\u0018", code: "KeyX", ctrlKey: true, shiftKey: true }))).toBe(true);
  });

  it("names the combination the way the dialogs show it", () => {
    expect(LEAVE_KEYS).toEqual(["Ctrl", "Shift", "X"]);
  });
});
