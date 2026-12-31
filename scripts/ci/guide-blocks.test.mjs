// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { pair, shellBlocks, withValues } from "./guide-blocks.mjs";
import { PLAN } from "./install-guide-plan.mjs";

const guide = [
  "```sh", "A=1", "```",
  "## 1. First", "", "1. Do this:", "", "   ```sh", "   cat <<EOF", "     kept", "   EOF", "", "   ls", "   ```", "",
  "   ```text", "   ## not a heading", "   ```",
  "## 2. Second", "```sh", "# a comment", "run", "```",
].join("\n");

test("each shell block has its section, its line and its code without the list's indentation", () => {
  assert.deepEqual(shellBlocks(guide), [
    { section: "", line: 1, first: "A=1", code: "A=1\n" },
    { section: "1. First", line: 8, first: "cat <<EOF", code: "cat <<EOF\n  kept\nEOF\n\nls\n" },
    { section: "2. Second", line: 20, first: "# a comment", code: "# a comment\nrun\n" },
  ]);
  assert.throws(() => shellBlocks("```sh\nls\n"), /starts on line 1 is never closed/);
});

test("a block without a step and a step without a block are both named", () => {
  const blocks = shellBlocks(guide);
  const steps = [{ section: "1. First", starts: "cat" }];
  assert.deepEqual(pair(blocks, steps).map((p) => p.block.line), [8], "sections without a step are not covered");
  assert.throws(() => pair(blocks, [{ section: "2. Second", starts: "other" }]), /no step for the block that starts with: # a comment\n"2\. Second": no block starts with: other/);
});

test("an example value is replaced everywhere, and must be there", () => {
  assert.equal(withValues("a 10.0.0.1 b 10.0.0.1", { "10.0.0.1": "$&" }), "a $& b $&");
  assert.throws(() => withValues("a", { "10.0.0.1": "x" }), /no longer has the example value: 10\.0\.0\.1/);
});

for (const { guide: file, steps } of PLAN) {
  test(`the installation test has a step for every shell block of ${file}'s covered sections`, () => {
    for (const { block, step } of pair(shellBlocks(readFileSync(file, "utf8")), steps)) {
      assert.ok(step.skip || step.on, `line ${block.line} is neither run nor skipped with a reason`);
      withValues(block.code, step.values);
    }
  });
}
