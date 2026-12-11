import { describe, expect, it } from "vitest";

import { plural } from "./totals";

describe("plural", () => {
  it("says one thing in the singular and any other count in the plural", () => {
    expect(plural(1, "module")).toBe("1 module");
    expect(plural(0, "module")).toBe("0 modules");
    expect(plural(9, "module")).toBe("9 modules");
    expect(plural(2, "entry", "entries")).toBe("2 entries");
  });
});
