// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { pair, shellBlocks, withRelease, withValues } from "./guide-blocks.mjs";
import { NETWORK, PLAN, UPGRADE } from "./install-guide-plan.mjs";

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

test("the release a guide names becomes the newest published one", () => {
  assert.equal(withRelease("TAG=v0.1.0-alpha.37        # the release\ncurl $TAG", "v0.1.0-alpha.36"), "TAG=v0.1.0-alpha.36        # the release\ncurl $TAG");
  assert.throws(() => withRelease("TAG=$(curl x)", "v0.1.0"), /no longer names a release/);
});

for (const [layout, plan] of Object.entries({ install: PLAN, upgrade: UPGRADE })) for (const { guide: file, steps } of plan) {
  test(`${layout}: a step for every shell block of ${file}, ${steps[0].section || "values"} and on`, () => {
    for (const { block, step } of pair(shellBlocks(readFileSync(file, "utf8")), steps)) {
      assert.ok(step.skip || step.on, `line ${block.line} is neither run nor skipped with a reason`);
      withValues(block.code, step.values);
      if (step.on && /^\s*TAG=v\d/m.test(block.code)) assert.ok(step.release, `line ${block.line} names a release, which may not be published yet`);
    }
  });
}

test("when GitHub's hourly limit answers 403, the tag set by hand gives the answer the guide calls good", () => {
  const step = PLAN.flatMap((g) => g.steps).find((s) => s.otherwise);
  assert.match("curl: (22) The requested URL returned error: 403\n x86_64\n", step.otherwise.when);
  assert.match("curl: (7) Failed to connect to api.github.com port 443 after 1 ms: Could not connect to server\n x86_64\n", step.otherwise.when);
  assert.doesNotMatch("v0.1.0-alpha.36 x86_64\n", step.otherwise.when);
  const out = execFileSync("bash", ["-c", `uname() { echo x86_64; }\n${step.otherwise.code.replace("{newest}", "v0.1.0-alpha.36")}`], { encoding: "utf8" });
  for (const g of step.good) assert.match(out, g);
});

test("only a missing connection or an answer 5xx is worth typing a block again", () => {
  for (const l of ["curl: (7) Failed to connect to api.github.com port 443 after 9 ms: Could not connect to server", "curl: (6) Could not resolve host: github.com", "curl: (22) The requested URL returned error: 503"]) assert.match(l, NETWORK);
  for (const l of ["curl: (22) The requested URL returned error: 404", "curl: (22) The requested URL returned error: 403", "curl: (60) SSL certificate problem"]) assert.doesNotMatch(l, NETWORK);
});

test("the upgrade starts from an earlier release, and carries the newest in when GitHub's API does not answer", () => {
  const first = PLAN.flatMap((g) => g.steps).find((s) => s.older);
  const out = execFileSync("bash", ["-c", `uname() { echo x86_64; }\n${first.older.replace("{previous}", "v0.1.0-alpha.35")}`], { encoding: "utf8" });
  for (const g of first.good) assert.match(out, g);
  const apply = UPGRADE.flatMap((g) => g.steps).find((s) => s.starts === "apelora-upgrade apply");
  for (const l of ["cannot read the list of releases from api.github.com", "no build attestation is published for apelora-studio-v0.1.0-alpha.36.tar.gz"]) assert.match(`apelora-upgrade: ${l}\n`, apply.otherwise.when);
  assert.doesNotMatch("apelora-upgrade: the build attestation of apelora-studio-v0.1.0-alpha.36.tar.gz did not verify\n", apply.otherwise.when, "a proof that does not verify is never worked around");
});
