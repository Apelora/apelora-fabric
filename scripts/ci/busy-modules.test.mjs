// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import test from "node:test";
import { LOADS, memory, row } from "./busy-modules.mjs";

const load = (module) => LOADS.find((l) => l.module === module);

test("shared memory counts as a module's own memory, not as cache", () => {
  assert.deepEqual(memory("anon 100\nfile 1000\nkernel 20\nshmem 300\n"), { own: 420, cache: 700 });
});

test("a load with failed requests is refused, not counted", () => {
  const ab = "Complete requests:      5000\nFailed requests:        0\n";
  assert.equal(load("nginx-01").count(ab), 5000);
  assert.throws(() => load("nginx-01").count(ab.replace("0\n", "3\n").replace("Failed requests:        0", "Failed requests:        3")), /failed requests/);
  assert.throws(() => load("nginx-01").count(`${ab}Non-2xx responses:      5000\n`), /failed requests/);
  const pg = "number of transactions actually processed: 812\nnumber of failed transactions: 0 (0.000%)\n";
  assert.equal(load("postgresql-01").count(pg), 812);
  assert.throws(() => load("postgresql-01").count(pg.replace("s: 0", "s: 2")), /failed transactions/);
  assert.throws(() => load("valkey-01").count("Could not connect"), /no result/);
});

test("the table divides processor time by requests and by seconds", () => {
  assert.equal(
    row({ what: "X", unit: "request", count: 200_000, seconds: 20, cpu: 10_000_000, idle: 4 * 1048576, busy: 6 * 1048576, cache: 0 }),
    "| X | 10,000 per second | 50 µs per request | 0.5 | 4 MiB | 6 MiB | 0 MiB |",
  );
});
