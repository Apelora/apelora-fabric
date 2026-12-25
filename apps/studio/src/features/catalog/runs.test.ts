// SPDX-License-Identifier: AGPL-3.0-only
import { MODULE_CLASSES, RUNTIMES } from "@apelora/module-catalog";
import { describe, expect, it } from "vitest";

import { whatRuns } from "./runs";

const byId = (id: string) => MODULE_CLASSES.find((c) => c.id === id)!;

describe("whatRuns", () => {
  it("says a class runs exactly when a deployment would create instances of it", () => {
    for (const c of MODULE_CLASSES) expect([c.id, whatRuns(c) === "runs"]).toEqual([c.id, c.id in RUNTIMES]);
  });

  it("tells the network's own modules from the ones that are only drawn", () => {
    expect(whatRuns(byId("gateway"))).toBe("network");
    expect(whatRuns(byId("network"))).toBe("network");
    expect(whatRuns(byId("frr"))).toBe("design");
    expect(whatRuns(undefined)).toBe("design");
    // A copy somebody made of a class is their own, whatever it is called.
    expect(whatRuns({ ...byId("gateway"), custom: true })).toBe("design");
  });
});
