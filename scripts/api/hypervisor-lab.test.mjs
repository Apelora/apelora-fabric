// SPDX-License-Identifier: AGPL-3.0-only
// Never connect to a guest. Supply the inventory through a local SSH stand-in.
import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { env, platform } from "node:process";

function lab(t) {
  const dir = mkdtempSync(join(tmpdir(), "apelora-stage1-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "ssh"), `#!/bin/bash
echo "$*" >> "$HOME/calls"
[[ $* == *StrictHostKeyChecking=yes* && $* == *BatchMode=yes* && $* == *ClearAllForwardings=yes* ]] || exit 99
while [[ $# -gt 0 && $1 != hv-* ]]; do shift; done
host=$1
[[ $2 == bash && $3 == -s ]] || exit 98
bash -n || exit 97
case $host in
  hv-plane)   facts="2 8000000 40 0 1 no" ;;
  hv-restore) facts="2 4000000 40 0 1 no" ;;
  hv-m[1-4])  facts="4 16000000 40 100 3 yes" ;;
  hv-san)     facts="2 2000000 20 100 1 no" ;;
  *) exit 96 ;;
esac
os=debian:13 arch=x86_64 clock=yes
case "$FAULT/$host" in
  bad/hv-plane) os=debian:12 ;;
  bad/hv-restore) arch=aarch64 ;;
  bad/hv-m1) facts="2 8000000 40 100 1 no" ;;
  bad/hv-m2) facts="4 16000000 140 0 3 yes" ;;
  bad/hv-m3) clock=no ;;
  bad/hv-m4) host=hv-m1 ;;
  bad/hv-san) facts="2 2000000 10 99 1 no" ;;
  two/hv-m*) facts="4 16000000 40 100 2 yes" ;;
  error/hv-plane) echo private-diagnostic >&2; exit 255 ;;
  error/hv-m1) echo "untrusted output"; exit 0 ;;
esac
echo "$host $os $arch $facts $clock"
`, { mode: 0o700 });
  return (fault, ...args) => {
    writeFileSync(join(dir, "calls"), "");
    const result = spawnSync("node", ["scripts/test-cluster/hypervisor-lab/preflight.mjs", ...args], {
      env: { HOME: dir, PATH: dir + ":" + env.PATH, FAULT: fault }, encoding: "utf8",
    });
    return { status: result.status, log: result.stdout + result.stderr, calls: readFileSync(join(dir, "calls"), "utf8") };
  };
}

test("Stage 1 plan and invalid options never contact guests", (t) => {
  const run = lab(t);
  const plan = run("");
  assert.equal(plan.status, 0, plan.log);
  assert.match(plan.log, /22 vCPU.*78 GiB.*760 GiB/);
  assert.equal(plan.calls, "");
  assert.deepEqual(run("", "--plan"), plan);
  for (const other of ["--apply", "--plan", "--check"]) {
    const invalid = run("", "--check", other);
    assert.equal(invalid.status, 2);
    assert.equal(invalid.calls, "");
  }
});

test("Stage 1 checks seven roles and distinguishes the two-card rehearsal", (t) => {
  const run = lab(t);
  const full = run("", "--check");
  assert.equal(full.status, 0, full.log);
  assert.equal(full.calls.trim().split("\n").length, 7);
  assert.match(full.log, /7\/7/);
  assert.equal(run("two", "--check").status, 1);
  const two = run("two", "--check", "--two-cards");
  assert.equal(two.status, 0, two.log);
  assert.match(two.log, /storage network unchecked/);
});

test("Stage 1 reports all undersized or misdirected guests in one pass", (t) => {
  const result = lab(t)("bad", "--check");
  assert.equal(result.status, 1);
  for (const reason of [/hv-plane.*Debian 13/, /hv-restore.*x86_64/, /hv-m1.*vCPU.*memory.*NIC.*KVM/,
    /hv-m2.*separate disk/, /hv-m3.*clock/, /hv-m4.*hostname/, /hv-san.*system disk.*separate disk/]) {
    assert.match(result.log, reason);
  }
  assert.match(result.log, /0\/7/);
});

test("Stage 1 fails closed on SSH and inventory errors without echoing remote text", (t) => {
  const result = lab(t)("error", "--check");
  assert.equal(result.status, 1);
  assert.match(result.log, /hv-plane.*SSH/);
  assert.match(result.log, /hv-m1.*inventory/);
  assert.doesNotMatch(result.log, /private-diagnostic|untrusted output/);
  assert.match(result.log, /5\/7/);
});

// Exercise the actual Bash inventory on Linux, replacing only the OS lookups
// that need specific hardware and a running time service.
test("Stage 1 traces the root through LVM and excludes it from the pool disks", { skip: platform !== "linux" }, () => {
  const script = readFileSync("scripts/test-cluster/hypervisor-lab/guest.sh", "utf8");
  function probe(extra, root) {
    return spawnSync("bash", ["-s"], {
      encoding: "utf8",
      env: { ...env, EXTRA: extra, ROOTS: root },
      input: `
timedatectl() { echo yes; }
findmnt() { echo 253:0; }
lsblk() {
  case "$1" in
    -snr) [[ $4 == /dev/block/253:0 ]] || return 1; echo "dm-0 lvm"; echo "vda1 part"; echo "$ROOTS" ;;
    -bdnr) echo "vda disk 150323855360"; echo "loop0 loop 214748364800"; echo "$EXTRA" ;;
    *) return 1 ;;
  esac
}
` + script,
    });
  }
  for (const [extra, expected] of [["", 0], ["vdb disk 107374182400", 100]]) {
    const result = probe(extra, "vda disk");
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.stdout.trim().split(" ").slice(5, 7), ["140", String(expected)]);
  }
  assert.equal(probe("", "vda disk\nvdb disk").status, 1);
});
