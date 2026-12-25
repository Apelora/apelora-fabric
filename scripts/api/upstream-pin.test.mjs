// SPDX-License-Identifier: AGPL-3.0-only
// The pinned Incus release must be the one the lab tested (scripts/upstream/check-tested.sh).
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { env } from "node:process";
import test from "node:test";

function check(pinned, release, evidence) {
  const dir = mkdtempSync(join(tmpdir(), "apelora-pin-"));
  try {
    const lock = join(dir, "upstream.lock.yaml");
    writeFileSync(
      lock,
      `version: 1\nupstreams:\n  incus:\n    pinned_tag: ${pinned}\n    tested_release: "${release}"\n    tested_with: ${evidence}\n`,
    );
    return spawnSync("bash", ["scripts/upstream/check-tested.sh"], {
      encoding: "utf8",
      env: { ...env, APELORA_UPSTREAM_LOCK: lock },
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const EVIDENCE = '"REAL INCUS TESTED 2026-12-09: the four-member lab"';

test("a pin the lab tested passes, with or without its patch number", () => {
  for (const [pinned, release] of [["v7.7.0", "7.7"], ["v7.7.0", "7.7.0"], ["v7.5.1", "7.5.1"]]) {
    const run = check(pinned, release, EVIDENCE);
    assert.equal(run.status, 0, `${pinned} tested as ${release}: ${run.stderr}`);
  }
});

test("a pin moved past the tested release is refused, and both releases are named", () => {
  const run = check("v7.8.0", "7.7", EVIDENCE);
  assert.equal(run.status, 1);
  assert.match(run.stderr, /v7\.8\.0/);
  assert.match(run.stderr, /7\.7/);
});

test("a patch release is not covered by the release before it", () => {
  assert.equal(check("v7.7.1", "7.7", EVIDENCE).status, 1);
});

test("the placeholder prepare-update.sh writes is refused even when the releases agree", () => {
  const run = check("v7.8.0", "7.8", "NOT TESTED with v7.8.0 yet (update pending review)");
  assert.equal(run.status, 1);
  assert.match(run.stderr, /tested_with/);
});

test("an empty tested release is refused", () => {
  assert.equal(check("v7.8.0", "", EVIDENCE).status, 1);
});
