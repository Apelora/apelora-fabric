// SPDX-License-Identifier: AGPL-3.0-only
// The verdict of soak.py on small invented runs, and the labs it refuses. Nothing is contacted.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";

const SCRIPT = path.join(import.meta.dirname, "../test-cluster/soak.py");
const MEMBERS = ["m1", "m2", "m3"];
const START = 1_800_000_000; // even, so that a round begins with it
const HOUR = 3600;

function python(args, env = {}) {
  const done = spawnSync("python3", ["-B", SCRIPT, ...args], { encoding: "utf8", env: { ...process.env, ...env } });
  return { ok: done.status === 0, text: done.stdout + done.stderr };
}

/** One service for two hours. `silent(member, second)` leaves a line out; `failed(second)` is no answer from anybody. */
function judge({ events = [], alerts = () => [], silent = () => false, failed = () => false }) {
  const folder = mkdtempSync(path.join(tmpdir(), "soak-"));
  const lab = { plane: "m1", members: MEMBERS, disposable: true, power: "/bin/false" };
  writeFileSync(path.join(folder, "options.json"), JSON.stringify({ lab, hours: 2, scale: 1, targets: [{ name: "shop" }] }));
  const all = [{ at: START, event: "start" }, ...events, { at: START + 2 * HOUR, event: "end", early: false }];
  writeFileSync(path.join(folder, "events.jsonl"), all.map((e) => JSON.stringify(e)).join("\n"));
  const samples = Array.from({ length: 120 }, (_, i) => ({ at: START + i * 60, db: 1e7, failed: 0, stuck: 0, alerts: alerts(i * 60) }));
  writeFileSync(path.join(folder, "samples.jsonl"), samples.map((s) => JSON.stringify(s)).join("\n"));
  for (const m of MEMBERS) {
    const lines = [];
    for (let t = 0; t < 2 * HOUR; t += 2)
      if (!silent(m, t)) lines.push(`${(START + t) / 2} 0 ${failed(t) ? "TimeoutError" : m === "m2" ? 200 : "OSError"} 5`);
    writeFileSync(path.join(folder, `requests-${m}.log`), lines.join("\n"));
  }
  return python(["report", folder]);
}

const off = [
  { at: START + HOUR, event: "inject", kind: "member-off", vm: "m2", number: 0 },
  { at: START + HOUR + 600, event: "ended", kind: "member-off", vm: "m2", number: 0, error: null },
  { at: START + HOUR + 660, event: "recovered", kind: "member-off", vm: "m2", number: 0, seconds: 60, why: null },
];
const offline = (t) => (t >= HOUR + 180 && t < HOUR + 600 ? [{ rule: "member-offline", subject: "m2", fired: START + HOUR + 150 }] : []);
const down = (t) => t >= HOUR && t < HOUR + 30;

test("a round counts as answered when one server got an answer", () => {
  const r = judge({});
  assert.ok(r.ok, r.text);
  assert.match(r.text, /shop\s+3600\s+0\s+0/);
});

test("too many failed rounds outside a failure fail the run", () => {
  const r = judge({ failed: (t) => t < 20 });
  assert.ok(!r.ok);
  assert.match(r.text, /shop: 0\.28% of the requests outside a failure had no answer/);
});

test("rounds that went away with the log of the server that lost its power are not failures", () => {
  const lost = (m, t) => m === "m2" && t >= HOUR - 20 && t < HOUR + 600;
  const r = judge({ events: off, alerts: offline, failed: down, silent: lost });
  assert.ok(r.ok, r.text);
});

test("rounds before a failure that this server did log are failures", () => {
  const r = judge({ events: off, alerts: offline, failed: (t) => (t >= HOUR - 20 && t < HOUR) || down(t) });
  assert.ok(!r.ok);
  assert.match(r.text, /outside a failure had no answer/);
});

test("a server that was off without its alert fails the run", () => {
  const r = judge({ events: off, failed: down });
  assert.ok(!r.ok);
  assert.match(r.text, /member-off raised no alert member-offline/);
});

test("an injection that went wrong fails the run although the lab recovered", () => {
  const events = off.map((e) => (e.event === "ended" ? { ...e, error: "it did not go off" } : e));
  const r = judge({ events, alerts: offline });
  assert.ok(!r.ok);
  assert.match(r.text, /it did not go off/);
});

test("a lab is refused unless it is disposable and can be used", () => {
  const good = { disposable: true, plane: "p", members: MEMBERS, power: "/bin/false" };
  for (const [lab, why] of [
    [{ ...good, disposable: undefined }, /disposable/],
    [{ ...good, power: undefined }, /needs plane, power/],
    [{ ...good, members: ["m1", "m2"] }, /at least three members/],
    [{ ...good, plane: "m2" }, /has to be the first member/],
  ]) {
    const file = path.join(mkdtempSync(path.join(tmpdir(), "soak-lab-")), "lab.json");
    writeFileSync(file, JSON.stringify(lab));
    const r = python(["plan"], { SOAK_LAB: file });
    assert.ok(!r.ok);
    assert.match(r.text, why);
  }
});
