// SPDX-License-Identifier: AGPL-3.0-only
/* global Buffer, URL, console, performance, process, setTimeout */
// Measures the control plane and PostgreSQL under load: a release build on a database of its own
// and the mock cluster, filled through the API, then asked what the screens ask.
//
//   cargo build --release -p apelora-control-plane --features dev-worker
//   docker compose -f infra/dev/compose.yaml up -d
//   APPS=100 node scripts/load/api-load.mjs [--json result.json]
//
// APPS applications of MODULES modules with REPLICAS instances each; SECONDS per measurement at
// each of CLIENTS (requests under way at once). Incus is not measured: the mock answers at once,
// so an answer that needs inventory is slower on a real cluster. Nothing leaves this machine.
import { execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { writeFileSync } from "node:fs";
import http from "node:http";
import { createServer } from "node:net";
import { cpus, loadavg, totalmem } from "node:os";
import { fileURLToPath } from "node:url";

const number = (name, fallback) => {
  const n = Number(process.env[name] ?? fallback);
  if (!Number.isInteger(n) || n < 1) throw new Error(`${name}: a whole number of at least 1`);
  return n;
};
const APPS = number("APPS", 100);
const MODULES = number("MODULES", 5);
const REPLICAS = number("REPLICAS", 2);
const SECONDS = number("SECONDS", 10);
const CLIENTS = (process.env.CLIENTS ?? "1,16").split(",").map(Number);
const repo = fileURLToPath(new URL("../..", import.meta.url));
const binary = `${repo}/target/release/apelora-control-plane`;
const database = `apelora_load_${randomBytes(6).toString("hex")}`;
const DB = "apelora-dev-db";

const psql = (db, sql) => execFileSync("docker", ["exec", DB, "psql", "-U", "apelora", "-d", db, "-qtAc", sql], { encoding: "utf8" }).trim();
const say = (line) => process.stderr.write(`${new Date().toTimeString().slice(0, 8)} ${line}\n`);
const freePort = () => new Promise((resolve, reject) => {
  const s = createServer().once("error", reject).listen(0, "127.0.0.1", () => {
    const { port } = s.address();
    s.close(() => resolve(port));
  });
});

const port = await freePort();
const env = {
  PATH: process.env.PATH, RUST_LOG: "error",
  DATABASE_URL: `postgres://apelora:apelora-dev-only@127.0.0.1:15432/${database}`,
  APELORA_API_ADDR: `127.0.0.1:${port}`, APELORA_DEPLOY_PROJECTS: "apelora",
  APELORA_MOCK_WORKER: "1", APELORA_OUTBOX_SINK: "off", APELORA_IMAGE_CHECK_HOURS: "0",
  // One caller stands for many people here.
  APELORA_RATE_LIMIT_WRITES_PER_MIN: "0",
};
const agent = new http.Agent({ keepAlive: true, maxSockets: 1024 });
let token = "";

/** One request: its status, body size and milliseconds; the body only when asked for. */
function ask(method, path, body, keep = false) {
  const data = body === undefined ? undefined : JSON.stringify(body);
  const started = performance.now();
  return new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1", port, path: `/api/v1${path}`, method, agent,
      headers: { authorization: `Bearer ${token}`, ...(data && { "content-type": "application/json", "content-length": Buffer.byteLength(data) }) },
    }, (res) => {
      const parts = [];
      let bytes = 0;
      res.on("data", (d) => { bytes += d.length; if (keep) parts.push(d); });
      res.on("end", () => resolve({ status: res.statusCode, bytes, ms: performance.now() - started, text: keep ? Buffer.concat(parts).toString() : "" }));
      res.on("error", reject);
    });
    req.setTimeout(60_000, () => req.destroy(new Error("no answer in 60 s")));
    req.on("error", reject);
    req.end(data);
  });
}
async function must(method, path, body) {
  const r = await ask(method, path, body, true);
  if (r.status >= 300) throw new Error(`${method} ${path}: ${r.status} ${r.text.slice(0, 300)}`);
  return r.text ? JSON.parse(r.text) : null;
}
async function each(count, atOnce, work) {
  let next = 0;
  await Promise.all(Array.from({ length: atOnce }, async () => { while (next < count) await work(next++); }));
}

const appName = (n) => `load-${String(n).padStart(4, "0")}`;
const reference = (m) => `acme/service-${m}@sha256:${m.toString(16).padStart(64, "0")}`;
/** Images looked up by a tag, so that the application says what is known about them. */
const document = {
  apiVersion: "load", catalog: {
    classes: Array.from({ length: MODULES }, (_, m) => ({
      id: `service-${m}`, name: `Service ${m}`, description: "A module of the load test. ".repeat(20),
      runtime: { type: "oci", image: { registry: "https://ghcr.io", reference: reference(m), tag: "1.0" } },
    })),
  },
  spec: { modules: Array.from({ length: MODULES }, (_, m) => ({ id: `m${m}`, class: `service-${m}` })), connections: [] },
};
const deployment = {
  project: "apelora", document,
  modules: Array.from({ length: MODULES }, (_, m) => ({
    module: `m${m}`, replicas: REPLICAS, availability: "stateless",
    spec: {
      project: "apelora", name: `m${m}`, kind: "container", start: true,
      source: { protocol: "oci", server: "https://ghcr.io", alias: reference(m) },
      config: { "limits.cpu": "1", "limits.memory": "256MiB" },
    },
  })),
};

/** What the screens and a pipeline ask. `n` counts the requests, so writes go to different applications. */
const REQUESTS = [
  ["Applications page", "GET", () => "/applications"],
  ["One application", "GET", (n) => `/applications/${appName(n % APPS)}`],
  ["Status of an open design (every 5 s)", "GET", (n) => `/applications/${appName(n % APPS)}/status`],
  ["All instances", "GET", () => "/instances"],
  ["Recent jobs", "GET", () => "/jobs"],
  ["Who am I", "GET", () => "/whoami"],
  ["Plan a deployment", "POST", (n) => `/applications/${appName(n % APPS)}/plan`, deployment],
];

const cpuSeconds = (pid) => {
  const parts = execFileSync("ps", ["-o", "time=", "-p", String(pid)], { encoding: "utf8" }).trim().split(/[:-]/).map(Number);
  return parts.reduce((total, part) => total * 60 + part, 0);
};
const rssMib = (pid) => Math.round(Number(execFileSync("ps", ["-o", "rss=", "-p", String(pid)], { encoding: "utf8" })) / 1024);
const at = (sorted, q) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))];

async function measure([name, method, path, body], clients, pid) {
  const times = [];
  let n = 0, failed = 0, bytes = 0;
  const cpu = cpuSeconds(pid), started = performance.now(), until = started + SECONDS * 1000;
  await Promise.all(Array.from({ length: clients }, async () => {
    while (performance.now() < until) {
      const r = await ask(method, path(n++), body).catch(() => null);
      if (r?.status === 200) { times.push(r.ms); bytes += r.bytes; } else failed++;
    }
  }));
  const seconds = (performance.now() - started) / 1000;
  times.sort((a, b) => a - b);
  const round = (v) => (v === undefined ? null : Number(v.toPrecision(3)));
  return {
    request: name, clients, perSecond: round(times.length / seconds), p50: round(at(times, 0.5)), p95: round(at(times, 0.95)),
    p99: round(at(times, 0.99)), failed, kib: round(bytes / Math.max(1, times.length) / 1024), cores: round((cpuSeconds(pid) - cpu) / seconds),
  };
}

let server;
psql("postgres", `CREATE DATABASE ${database}`);
try {
  execFileSync(binary, ["migrate"], { env, cwd: repo, stdio: ["ignore", "ignore", "inherit"] });
  token = execFileSync(binary, ["token", "create", "--name", "load", "--role", "fabric-admin", "--expires-in-days", "1"], { env, cwd: repo, encoding: "utf8" }).trim().split("\n").at(-1);
  server = spawn(binary, [], { env, cwd: repo, stdio: ["ignore", "ignore", "inherit"] });
  for (let i = 0; ; i++) {
    if (server.exitCode !== null) throw new Error("the control plane stopped");
    if (await ask("GET", "/ready").then((r) => r.status === 200, () => false)) break;
    if (i > 100) throw new Error("the control plane does not get ready");
    await new Promise((r) => setTimeout(r, 200));
  }
  const idle = rssMib(server.pid);
  say(`deploying ${APPS} applications of ${MODULES} modules with ${REPLICAS} instances each`);
  let started = performance.now();
  await each(APPS, 8, (n) => must("POST", `/applications/${appName(n)}/deployments`, deployment));
  const deploySeconds = (performance.now() - started) / 1000;
  const wanted = APPS * MODULES * REPLICAS;
  for (;;) {
    const failed = Number(psql(database, "SELECT count(*) FROM jobs WHERE status = 'failed'"));
    if (failed) throw new Error(`${failed} jobs failed: ${psql(database, "SELECT DISTINCT left(last_error, 200) FROM jobs WHERE status = 'failed' LIMIT 3")}`);
    const done = Number(psql(database, "SELECT count(*) FROM jobs WHERE kind = 'instance.create' AND status = 'succeeded'"));
    if (done >= wanted) break;
    if (performance.now() - started > 1_800_000) throw new Error(`only ${done} of ${wanted} instances after 30 minutes`);
    await new Promise((r) => setTimeout(r, 1000));
  }
  const runSeconds = (performance.now() - started) / 1000;
  psql(database, "ANALYZE");
  const machine = { cpus: cpus().length, model: cpus()[0].model, memoryGib: Math.round(totalmem() / 2 ** 30), loadBefore: loadavg()[0].toFixed(1) };
  const rows = [];
  for (const request of REQUESTS) for (const clients of CLIENTS) {
    const row = await measure(request, clients, server.pid);
    rows.push(row);
    say(`${row.request} × ${clients}: ${row.perSecond}/s, p95 ${row.p95} ms, ${row.failed} failed`);
  }
  const result = {
    shape: { applications: APPS, modules: APPS * MODULES, instances: wanted, secondsEach: SECONDS }, machine: { ...machine, loadAfter: loadavg()[0].toFixed(1) },
    filled: { deploymentsPerSecond: Number((APPS / deploySeconds).toPrecision(3)), instanceJobsPerSecond: Number((wanted / runSeconds).toPrecision(3)) },
    memoryMib: { idle, after: rssMib(server.pid) }, databaseMib: Math.round(Number(psql(database, "SELECT pg_database_size(current_database())")) / 2 ** 20), rows,
  };
  console.log(`${APPS} applications, ${wanted} instances. Filling: ${result.filled.deploymentsPerSecond} deployments/s, ${result.filled.instanceJobsPerSecond} instance jobs/s.`);
  console.log(`Control plane ${idle} → ${result.memoryMib.after} MiB; database ${result.databaseMib} MiB; machine load ${machine.loadBefore} → ${result.machine.loadAfter} on ${machine.cpus} CPUs.\n`);
  console.log("| Request | At once | Per second | p50 ms | p95 ms | p99 ms | Failed | KiB | CPU cores |\n|---|---|---|---|---|---|---|---|---|");
  for (const r of rows) console.log(`| ${r.request} | ${r.clients} | ${r.perSecond} | ${r.p50} | ${r.p95} | ${r.p99} | ${r.failed} | ${r.kib} | ${r.cores} |`);
  const file = process.argv.indexOf("--json");
  if (file > 0) writeFileSync(process.argv[file + 1], `${JSON.stringify(result, null, 2)}\n`);
  if (rows.some((r) => r.failed)) process.exitCode = 1;
} finally {
  agent.destroy();
  if (server && server.exitCode === null) {
    const ended = new Promise((r) => server.once("exit", r));
    server.kill("SIGTERM");
    await ended;
  }
  psql("postgres", `DROP DATABASE IF EXISTS ${database} WITH (FORCE)`);
}
