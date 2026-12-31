// SPDX-License-Identifier: AGPL-3.0-only
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import { GIVE_UP_MS, repeatWhileVisible } from "./repeat";

const page = { visibilityState: "visible" };
beforeEach(() => { vi.useFakeTimers(); page.visibilityState = "visible"; vi.stubGlobal("document", page); });
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

test("asks again once the last question is answered, also when it failed", async () => {
  const answers: { ok: () => void; fail: (e: Error) => void }[] = [];
  const ask = vi.fn(() => new Promise<void>((ok, fail) => answers.push({ ok, fail })));
  const stop = repeatWhileVisible(ask, 5000);
  await vi.advanceTimersByTimeAsync(20_000);
  expect(ask).toHaveBeenCalledTimes(1);
  answers[0]!.fail(new Error("busy"));
  await vi.advanceTimersByTimeAsync(5000);
  expect(ask).toHaveBeenCalledTimes(2);
  answers[1]!.ok();
  await vi.advanceTimersByTimeAsync(5000);
  expect(ask).toHaveBeenCalledTimes(3);
  stop();
  answers[2]!.ok();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(ask).toHaveBeenCalledTimes(3);
});

test("a question that is never answered does not end it, and a hidden page asks nothing", async () => {
  const ask = vi.fn(() => new Promise<void>(() => undefined));
  const stop = repeatWhileVisible(ask, 5000);
  await vi.advanceTimersByTimeAsync(5000 + GIVE_UP_MS);
  expect(ask).toHaveBeenCalledTimes(2);
  page.visibilityState = "hidden";
  await vi.advanceTimersByTimeAsync(10 * GIVE_UP_MS);
  expect(ask).toHaveBeenCalledTimes(2);
  stop();
});
