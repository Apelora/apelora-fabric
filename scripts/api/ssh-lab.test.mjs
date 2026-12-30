// SPDX-License-Identifier: AGPL-3.0-only
// The limactl stand-in for a lab reached over SSH, with programs that only write down how they
// were called. Nothing is contacted.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";

const BIN = path.join(import.meta.dirname, "../test-cluster/ssh-lab");

/** Runs `limactl args` against a lab of three members, of which `down` do not answer. */
function limactl(args, { lab = {}, down = [], input = "" } = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), "ssh-lab-"));
  const log = path.join(dir, "calls");
  const program = (name, body) => writeFileSync(path.join(dir, name), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  program("ssh", `for w; do printf '[%s]' "$w"; done >> "${log}"; echo >> "${log}"
case " ${down.join(" ")} " in *" $6 "*) exit 255 ;; esac
[ "$7" = true ] || cat; exit 0`);
  program("scp", `echo "scp $*" >> "${log}"`);
  program("power", `echo "power $*" >> "${log}"`);
  const file = path.join(dir, "lab.json");
  const whole = { disposable: true, plane: "hv-plane", members: ["hv-m1", "hv-m2", "hv-m3"], power: path.join(dir, "power"), ...lab };
  writeFileSync(file, JSON.stringify(whole));
  const env = { ...process.env, PATH: `${BIN}:${dir}:${process.env.PATH}`, SOAK_LAB: file, SSH_LAB_WAIT: "1" };
  const done = spawnSync("limactl", args, { encoding: "utf8", env, input });
  return { status: done.status, out: done.stdout, err: done.stderr, calls: existsSync(log) ? readFileSync(log, "utf8") : "" };
}

test("a script on standard input reaches the member that stands for the machine", () => {
  const r = limactl(["shell", "--workdir", "/", "apelora-incus-2", "sudo", "bash", "-s"], { input: "echo hi\n" });
  assert.equal(r.status, 0, r.err);
  assert.match(r.calls, /\[hv-m2\]\[sudo bash -s\]/);
  assert.equal(r.out, "echo hi\n");
});

test("words with spaces and quotes stay one word on the other side", () => {
  const r = limactl(["shell", "--workdir", "/", "apelora-incus", "sudo", "bash", "-c", "echo 'a  b'; id"]);
  assert.ok(r.calls.includes(`[hv-m1][sudo bash -c 'echo '"'"'a  b'"'"'; id']`), r.calls);
});

test("the list names the lab's machines as the scripts know them, with their state", () => {
  assert.equal(limactl(["list", "--format", "{{.Name}}"]).out, "apelora-incus\napelora-incus-2\napelora-incus-3\n");
  const both = limactl(["list", "--format", "{{.Name}} {{.Status}}"], { down: ["hv-m3"] });
  assert.equal(both.out, "apelora-incus Running\napelora-incus-2 Running\napelora-incus-3 Stopped\n");
  assert.equal(limactl(["list", "--format", "{{.Status}}", "apelora-incus-3"], { down: ["hv-m3"] }).out, "Stopped\n");
});

test("a forced stop cuts the power and a start waits until the member answers", () => {
  assert.match(limactl(["stop", "-f", "apelora-incus-2"]).calls, /^power off hv-m2$/m);
  const up = limactl(["start", "--tty=false", "apelora-incus-2"]);
  assert.equal(up.status, 0, up.err);
  assert.match(up.calls, /^power on hv-m2\n.*\[hv-m2\]\[true\]/m);
  const dead = limactl(["start", "apelora-incus-2"], { down: ["hv-m2"] });
  assert.notEqual(dead.status, 0);
  assert.match(dead.err, /hv-m2 does not answer/);
});

test("a stop that is not forced is refused, because it is not the same failure", () => {
  const r = limactl(["stop", "apelora-incus-2"]);
  assert.notEqual(r.status, 0);
  assert.equal(r.calls, "");
  assert.match(r.err, /^limactl for an SSH lab: not known here/);
});

test("a file is copied to the member", () => {
  const r = limactl(["copy", "/tmp/a.tar.gz", "apelora-incus:/tmp/a.tar.gz"]);
  assert.match(r.calls, /^scp .*-- \/tmp\/a\.tar\.gz hv-m1:\/tmp\/a\.tar\.gz$/m);
});

test("the storage guest has a name of its own", () => {
  assert.match(limactl(["shell", "--workdir", "/", "apelora-san", "true"], { lab: { san: "hv-san" } }).calls, /\[hv-san\]\[true\]/);
  assert.notEqual(limactl(["shell", "--workdir", "/", "apelora-san", "true"]).status, 0);
});

test("a machine outside the lab, an unknown command and a lab that is not disposable are refused", () => {
  for (const [args, options] of [
    [["shell", "--workdir", "/", "apelora-incus-4", "true"], {}],
    [["shell", "--workdir", "/", "somebody-else", "true"], {}],
    [["delete", "apelora-incus-2"], {}],
    [["stop", "-f", "apelora-incus-2"], { lab: { disposable: false } }],
  ]) {
    const r = limactl(args, options);
    assert.notEqual(r.status, 0, args.join(" "));
    assert.equal(r.calls, "", args.join(" "));
    assert.match(r.err, /^limactl for an SSH lab: /);
  }
});
