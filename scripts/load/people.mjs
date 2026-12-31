// SPDX-License-Identifier: AGPL-3.0-only
/* global Buffer, URL, console, performance, process, setTimeout */
// Simulates thousands of people who have Apelora open at the same time: each with a session, an
// organisation and roles of their own, on a database with a long history. Each open page asks
// again every 5 seconds, one question at a time, as the screens do. PILE_UP=1 asks again without
// waiting for the last answer, as other programs may.
//
//   cargo build --release -p apelora-control-plane --features dev-worker
//   PEOPLE=500,2000,5000 node scripts/load/people.mjs [--json result.json]
//
// On a Mac, give it a Linux build of the program with LINUX_BINARY=<path>: it then runs next to
// its database, as in an installation. Docker's port forwarding there takes 4 ms for every round
// trip to the database, which would be all this measures.
//
// APPS applications (4 instances each) in ORGS organisations; JOBS finished jobs and AUDIT audit
// events of history; SECONDS of load for each number of PEOPLE. The mock cluster stands for Incus
// and answers at once. The script starts a PostgreSQL container of its own and removes it at the
// end (KEEP=1 leaves it for a closer look). Nothing leaves this machine.
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { writeFileSync } from "node:fs";
import http from "node:http";
import { createServer } from "node:net";
import { cpus, loadavg } from "node:os";
import { fileURLToPath } from "node:url";

const number = (name, fallback) => {
  const n = Number(process.env[name] ?? fallback);
  if (!Number.isInteger(n) || n < 0) throw new Error(`${name}: a whole number`);
  return n;
};
const STEPS = (process.env.PEOPLE ?? "500,2000,5000").split(",").map(Number);
const MOST = Math.max(...STEPS);
const APPS = number("APPS", 500);
const ORGS = number("ORGS", 100);
const JOBS = number("JOBS", 300_000);
const AUDIT = number("AUDIT", 1_000_000);
const SECONDS = number("SECONDS", 30);
const EVERY_MS = 5000;
const TIMEOUT_MS = 30_000; // the screens ask again after this long (apps/studio/src/repeat.ts)
const PILE_UP = !!process.env.PILE_UP;
const repo = fileURLToPath(new URL("../..", import.meta.url));
const binary = process.env.BINARY ?? `${repo}/target/release/apelora-control-plane`;
const linux = process.env.LINUX_BINARY;
const box = `apelora-load-${process.pid}`;

const say = (line) => process.stderr.write(`${new Date().toTimeString().slice(0, 8)} ${line}\n`);
const pause = (ms) => new Promise((r) => setTimeout(r, ms));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8", stdio: ["pipe", "pipe", "pipe"] }).trim();
const psql = (sql) => execFileSync("docker", ["exec", "-i", box, "psql", "-U", "apelora", "-d", "apelora", "-qtA", "-v", "ON_ERROR_STOP=1"], { input: sql, encoding: "utf8", maxBuffer: 2 ** 28 }).trim();
const freePort = () => new Promise((resolve, reject) => {
  const s = createServer().once("error", reject).listen(0, "127.0.0.1", () => {
    const { port } = s.address();
    s.close(() => resolve(port));
  });
});

const [port, dbPort] = [await freePort(), await freePort()];
const env = {
  PATH: process.env.PATH, RUST_LOG: "error",
  DATABASE_URL: `postgres://apelora:load-only@127.0.0.1:${linux ? 5432 : dbPort}/apelora`,
  APELORA_API_ADDR: linux ? "0.0.0.0:8080" : `127.0.0.1:${port}`, ...(linux && { APELORA_BEHIND_PROXY: "1" }), APELORA_DEPLOY_PROJECTS: "apelora",
  APELORA_MOCK_WORKER: "1", APELORA_OUTBOX_SINK: "off", APELORA_IMAGE_CHECK_HOURS: "0",
  APELORA_RATE_LIMIT_WRITES_PER_MIN: "0",
  ...Object.fromEntries(Object.entries(process.env).filter(([k]) => k.startsWith("APELORA_"))),
};
/** Runs the program with `args` and returns what it printed. */
const inBox = (args, ...more) => ["run", "--rm", "--network", `container:${box}`, "-v", `${linux}:/apelora:ro`, ...Object.entries(env).filter(([k]) => k !== "PATH").flatMap(([k, v]) => ["-e", `${k}=${v}`]), ...more, "debian:trixie-slim", "/apelora", ...args];
const run = (args) => execFileSync(linux ? "docker" : binary, linux ? inBox(args) : args, { env, cwd: repo, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
const agent = new http.Agent({ keepAlive: true, maxSockets: 2000 });

function ask(method, path, token, body, keep = false) {
  const data = body === undefined ? undefined : JSON.stringify(body);
  return new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1", port, path: `/api/v1${path}`, method, agent,
      headers: { authorization: `Bearer ${token}`, ...(data && { "content-type": "application/json", "content-length": Buffer.byteLength(data) }) },
    }, (res) => {
      const parts = [];
      let bytes = 0;
      res.on("data", (d) => { bytes += d.length; if (keep) parts.push(d); });
      res.on("end", () => resolve({ status: res.statusCode, bytes, text: keep ? Buffer.concat(parts).toString() : "" }));
      res.on("error", reject);
    });
    req.setTimeout(TIMEOUT_MS, () => req.destroy(new Error("timeout")));
    req.on("error", reject);
    req.end(data);
  });
}

const appName = (n) => `load-${String(n).padStart(4, "0")}`;
/** The project of application n: early organisations have many applications, late ones few. */
const projectOf = (n) => Math.floor(ORGS * (n / APPS) ** 2);
const appsOf = Array.from({ length: ORGS }, () => []);
for (let n = 0; n < APPS; n++) appsOf[projectOf(n)].push(n);
const personToken = (i) => `apu_${createHash("sha256").update(`person-${i}`).digest("hex")}`;
const image = (m) => `acme/service-${m}@sha256:${m.toString(16).padStart(64, "0")}`;
const document = {
  apiVersion: "load",
  catalog: { classes: [0, 1].map((m) => ({ id: `service-${m}`, name: `Service ${m}`, description: "A module of the load test. ".repeat(20), runtime: { type: "oci", image: { registry: "https://ghcr.io", reference: image(m), tag: "1.0" } } })) },
  spec: { modules: [0, 1].map((m) => ({ id: `m${m}`, name: `Module ${m}`, class: `service-${m}` })), connections: [] },
};
const deployment = {
  project: "apelora", document,
  modules: [0, 1].map((m) => ({
    module: `m${m}`, replicas: 2, availability: "stateless",
    spec: { project: "apelora", name: `m${m}`, kind: "container", start: true, source: { protocol: "oci", server: "https://ghcr.io", alias: image(m) }, config: { "limits.cpu": "1", "limits.memory": "256MiB" } },
  })),
};

const uuid = (kind, i) => `md5('${kind}-' || ${i})::uuid`;
/** People, organisations, roles and a long history, written straight into the database. */
function seed() {
  psql(`BEGIN;
    INSERT INTO organizations (id, slug, name) SELECT ${uuid("org", "o")}, 'org-' || o, 'Organisation ' || o FROM generate_series(0, ${ORGS - 1}) o;
    INSERT INTO projects (id, organization_id, slug, name) SELECT ${uuid("project", "o")}, ${uuid("org", "o")}, 'main', 'Main' FROM generate_series(0, ${ORGS - 1}) o;
    UPDATE applications SET project_id = ${uuid("project", `floor(${ORGS} * power(right(name, 4)::float / ${APPS}, 2))::int`)} WHERE name LIKE 'load-%';
    INSERT INTO groups (id, organization_id, name) SELECT ${uuid("group", "o")}, ${uuid("org", "o")}, 'everyone-' || o FROM generate_series(0, ${ORGS - 1}) o;
    INSERT INTO users (id, issuer, subject, username) SELECT ${uuid("person", "i")}, 'load', 'person-' || i, 'person-' || i FROM generate_series(0, ${MOST - 1}) i;
    INSERT INTO group_members (group_id, user_id, added_by) SELECT ${uuid("group", `i % ${ORGS}`)}, ${uuid("person", "i")}, 'load' FROM generate_series(0, ${MOST - 1}) i;
    INSERT INTO role_assignments (id, principal_type, principal_id, builtin_role, scope_type, organization_id, created_by)
      SELECT gen_random_uuid(), 'group', ${uuid("group", "o")}, r, 'organization', ${uuid("org", "o")}, 'load' FROM generate_series(0, ${ORGS - 1}) o, unnest(ARRAY['viewer', 'auditor']) r;
    INSERT INTO role_assignments (id, principal_type, principal_id, builtin_role, scope_type, project_id, created_by)
      SELECT gen_random_uuid(), 'user', ${uuid("person", "i")}, 'application-designer', 'project', ${uuid("project", `i % ${ORGS}`)}, 'load' FROM generate_series(0, ${MOST - 1}) i;
    INSERT INTO user_sessions (id, user_id, token_hash, method, expires_at)
      SELECT gen_random_uuid(), ${uuid("person", "i")}, sha256(convert_to('apu_' || encode(sha256(convert_to('person-' || i, 'UTF8')), 'hex'), 'UTF8')), 'directory', now() + interval '8 hours' FROM generate_series(0, ${MOST - 1}) i;
    ALTER TABLE jobs DISABLE TRIGGER jobs_queued;
    INSERT INTO jobs (id, kind, application_id, payload, status, attempts, created_at, updated_at, queued_by)
      SELECT gen_random_uuid(), (ARRAY['instance.create', 'instance.restart', 'network.sync', 'volume.backup'])[1 + j % 4], a.ids[1 + j % ${APPS}],
             jsonb_build_object('project', 'apelora', 'name', 'load-' || j % ${APPS}, 'spec', repeat('x', 400)), CASE WHEN j % 50 = 0 THEN 'failed' ELSE 'succeeded' END, 1,
             now() - (j * interval '90 days' / ${Math.max(1, JOBS)}), now() - (j * interval '90 days' / ${Math.max(1, JOBS)}), 'user:' || ${uuid("person", `j % ${MOST}`)}
      FROM generate_series(1, ${JOBS}) j, (SELECT array_agg(id ORDER BY name) ids FROM applications WHERE name LIKE 'load-%') a;
    ALTER TABLE jobs ENABLE TRIGGER jobs_queued;
    INSERT INTO audit_events (at, actor, action, target, detail, actor_type, actor_name, scope)
      SELECT now() - ((${AUDIT} - e) * interval '365 days' / ${Math.max(1, AUDIT)}), 'user:' || ${uuid("person", `e % ${MOST}`)}, (ARRAY['application.deploy', 'application.draft.saved', 'auth.signed_in', 'instance.state'])[1 + e % 4],
             'load-' || e % ${APPS}, jsonb_build_object('requestId', md5(e::text)), 'user', 'person-' || e % ${MOST},
             jsonb_build_object('organization', ${uuid("org", `e % ${ORGS}`)}, 'project', ${uuid("project", `e % ${ORGS}`)})
      FROM generate_series(1, ${AUDIT}) e;
    COMMIT; VACUUM ANALYZE;`);
}

/** What the open pages ask, and how many of 100 people have each open. */
const PAGES = [
  ["Applications", 45, () => "/applications"],
  ["One application", 20, (app) => `/applications/${app}`],
  ["An open design", 20, (app) => `/applications/${app}/status`],
  ["Operations", 5, () => "/jobs"],
  ["Operations, failed only", 3, () => "/jobs?status=failed"],
  ["Audit log", 4, () => "/audit"],
  ["Who am I", 3, () => "/whoami"],
];
const pageOf = (i) => {
  let at = (i * 37) % 100;
  return PAGES.find(([, share]) => (at -= share) < 0);
};
/** A person looks at an application of their own organisation; without one, at the list. */
const requestOf = (i) => {
  const mine = appsOf[i % ORGS];
  const page = pageOf(i);
  return mine.length || !page[2]("x").includes("x") ? [page[0], page[2](appName(mine[i % Math.max(1, mine.length)] ?? 0))] : [PAGES[0][0], "/applications"];
};

const cpuSeconds = (pid) => linux ? Number(docker("exec", `${box}-api`, "sed", "-n", "s/^usage_usec //p", "/sys/fs/cgroup/cpu.stat")) / 1e6 : execFileSync("ps", ["-o", "time=", "-p", String(pid)], { encoding: "utf8" }).trim().split(/[:-]/).map(Number).reduce((t, p) => t * 60 + p, 0);
const rssMib = (pid) => linux ? Math.round(Number(docker("exec", `${box}-api`, "sed", "-n", "s/^anon //p", "/sys/fs/cgroup/memory.stat")) / 2 ** 20) : Math.round(Number(execFileSync("ps", ["-o", "rss=", "-p", String(pid)], { encoding: "utf8" })) / 1024);
const dbCpu = () => Number(docker("exec", box, "sh", "-c", "sed -n 's/^usage_usec //p' /sys/fs/cgroup/cpu.stat")) / 1e6;
const at = (sorted, q) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))];
const round = (v) => (v === undefined ? null : Number(v.toPrecision(3)));

/** `people` pages open for SECONDS. Times count from when the question was due. */
async function crowd(people, pid) {
  const seen = new Map(PAGES.map(([name]) => [name, { times: [], bytes: 0 }]));
  const failures = {};
  const open = [];
  const [cpu, db, started] = [cpuSeconds(pid), dbCpu(), performance.now()];
  await Promise.all(Array.from({ length: people }, async (_, i) => {
    const [page, path] = requestOf(i);
    const token = personToken(i);
    const row = seen.get(page);
    for (let due = started + (i / people) * EVERY_MS; due < started + SECONDS * 1000; due += EVERY_MS) {
      await pause(Math.max(0, due - performance.now()));
      const answered = ask("GET", path, token).then((r) => {
        if (r.status === 200) { row.times.push(performance.now() - due); row.bytes += r.bytes; } else failures[r.status] = (failures[r.status] ?? 0) + 1;
      }, (e) => { const why = e.code ?? e.message; failures[why] = (failures[why] ?? 0) + 1; });
      if (PILE_UP) open.push(answered);
      else {
        await answered;
        while (due + EVERY_MS < performance.now()) due += EVERY_MS;
      }
    }
  }));
  await Promise.all(open);
  const seconds = (performance.now() - started) / 1000;
  const all = [...seen.values()].flatMap((r) => r.times).sort((a, b) => a - b);
  const failed = Object.values(failures).reduce((a, b) => a + b, 0);
  return {
    people, perSecond: round(all.length / seconds), p50: round(at(all, 0.5)), p95: round(at(all, 0.95)), p99: round(at(all, 0.99)), failed, failures,
    apiCores: round((cpuSeconds(pid) - cpu) / seconds), databaseCores: round((dbCpu() - db) / seconds), memoryMib: rssMib(pid),
    pages: [...seen].map(([page, r]) => { const t = r.times.sort((a, b) => a - b); return { page, answers: t.length, p50: round(at(t, 0.5)), p95: round(at(t, 0.95)), kib: round(r.bytes / Math.max(1, t.length) / 1024) }; }),
  };
}

/** One download, as an administrator: when its first byte and its last arrived, and its size. */
function download(path, token) {
  const started = performance.now();
  return new Promise((resolve, reject) => {
    http.get({ host: "127.0.0.1", port, path: `/api/v1${path}`, headers: { authorization: `Bearer ${token}` } }, (res) => {
      let [first, bytes] = [undefined, 0];
      res.on("data", (d) => { first ??= performance.now(); bytes += d.length; });
      res.on("end", () => resolve({ report: path, status: res.statusCode, firstMs: round(first - started), allMs: round(performance.now() - started), mib: round(bytes / 2 ** 20) }));
      res.on("error", reject);
    }).on("error", reject);
  });
}

let server;
docker("run", "-d", "--rm", "--name", box, "-e", "POSTGRES_USER=apelora", "-e", "POSTGRES_PASSWORD=load-only", "-e", "POSTGRES_DB=apelora", "-p", `127.0.0.1:${dbPort}:5432`, "-p", `127.0.0.1:${port}:8080`,
  "--shm-size", "1g", "postgres:18-alpine", "-c", "shared_preload_libraries=pg_stat_statements", "-c", "max_connections=200");
try {
  for (let i = 0; ; i++) {
    try { psql("CREATE EXTENSION IF NOT EXISTS pg_stat_statements"); break; } catch (e) { if (i > 60) throw e; await pause(500); }
  }
  await pause(1500);
  run(["migrate"]);
  const admin = run(["token", "create", "--name", "load", "--role", "fabric-admin", "--expires-in-days", "1"]).trim().split("\n").at(-1);
  server = spawn(linux ? "docker" : binary, linux ? inBox([], "--name", `${box}-api`) : [], { env, cwd: repo, stdio: ["ignore", "ignore", "inherit"] });
  for (let i = 0; !(await ask("GET", "/ready", admin).then((r) => r.status === 200, () => false)); i++) {
    if (server.exitCode !== null || i > 100) throw new Error("the control plane does not get ready");
    await pause(200);
  }
  say(`deploying ${APPS} applications`);
  let next = 0;
  await Promise.all(Array.from({ length: 8 }, async () => {
    while (next < APPS) {
      const r = await ask("POST", `/applications/${appName(next++)}/deployments`, admin, deployment, true);
      if (r.status >= 300) throw new Error(`deployment: ${r.status} ${r.text.slice(0, 300)}`);
    }
  }));
  while (Number(psql("SELECT count(*) FROM jobs WHERE status IN ('pending', 'running')"))) await pause(1000);
  say(`writing ${MOST} people, ${JOBS} jobs and ${AUDIT} audit events`);
  seed();
  for (const i of [0, 1, ORGS]) {
    const r = await ask("GET", "/applications", personToken(i), undefined, true);
    const names = r.status === 200 ? JSON.parse(r.text).items.length : r.text;
    if (names !== appsOf[i % ORGS].length) throw new Error(`person ${i} sees ${names} applications, not ${appsOf[i % ORGS].length}`);
  }
  // How long the database takes for a statement that does nothing: other work on this machine shows here.
  const emptyMs = Number(/latency average = ([\d.]+)/.exec(docker("exec", box, "sh", "-c", "echo 'SELECT 1;' > /tmp/empty.sql && pgbench -n -c 4 -T 3 -U apelora -f /tmp/empty.sql apelora"))?.[1]);
  const steps = [];
  for (const people of STEPS) {
    psql("SELECT pg_stat_statements_reset()");
    const step = await crowd(people, server.pid);
    step.queries = psql(`SELECT json_agg(q) FROM (SELECT calls, round(mean_exec_time::numeric, 2) AS "meanMs", round(total_exec_time::numeric) AS "totalMs", rows, left(regexp_replace(query, '\\s+', ' ', 'g'), 220) AS query
      FROM pg_stat_statements WHERE query NOT LIKE '%pg_stat%' ORDER BY total_exec_time DESC LIMIT 15) q`);
    step.queries = JSON.parse(step.queries || "[]");
    steps.push(step);
    say(`${people} people: ${step.perSecond}/s, p50 ${step.p50} ms, p95 ${step.p95} ms, ${step.failed} failed ${JSON.stringify(step.failures)}, API ${step.apiCores} cores, database ${step.databaseCores} cores`);
    await pause(3000);
  }
  // The reports that cover everything, while REPORT_PEOPLE others have their pages open.
  const reports = [];
  const beside = crowd(number("REPORT_PEOPLE", 500), server.pid);
  for (const path of ["/identity/access-review/export", "/audit/export?format=csv", "/support-bundle"]) reports.push({ ...(await download(path, admin)), memoryMib: rssMib(server.pid) });
  const during = await beside;
  const result = { reports, during, shape: { applications: APPS, instances: APPS * 4, organisations: ORGS, jobs: JOBS, auditEvents: AUDIT, secondsEach: SECONDS }, machine: { cpus: cpus().length, model: cpus()[0].model, load: loadavg()[0].toFixed(1), emptyStatementMs: emptyMs }, databaseMib: Math.round(Number(psql("SELECT pg_database_size('apelora')")) / 2 ** 20), steps };
  console.log(`${APPS} applications, ${APPS * 4} instances, ${JOBS} jobs, ${AUDIT} audit events (${result.databaseMib} MiB). Machine load ${result.machine.load} on ${result.machine.cpus} CPUs; an empty statement takes ${emptyMs} ms with four at once.\n`);
  console.log("| People | Answers/s | p50 ms | p95 ms | p99 ms | Failed | API cores | Database cores | API MiB |\n|---|---|---|---|---|---|---|---|---|");
  for (const s of steps) console.log(`| ${s.people} | ${s.perSecond} | ${s.p50} | ${s.p95} | ${s.p99} | ${s.failed} | ${s.apiCores} | ${s.databaseCores} | ${s.memoryMib} |`);
  const last = steps.at(-1);
  console.log(`\nWith ${last.people} people:\n\n| Page | Answers | p50 ms | p95 ms | KiB |\n|---|---|---|---|---|`);
  for (const p of last.pages) console.log(`| ${p.page} | ${p.answers} | ${p.p50} | ${p.p95} | ${p.kib} |`);
  console.log("\n| Query | Calls | Mean ms | Total ms | Rows |\n|---|---|---|---|---|");
  for (const q of last.queries) console.log(`| ${q.query.replaceAll("|", "\\|")} | ${q.calls} | ${q.meanMs} | ${q.totalMs} | ${q.rows} |`);
  console.log(`\nReports, with ${during.people} people working (p95 ${during.p95} ms, ${during.failed} failed):\n\n| Report | Status | First byte ms | All ms | MiB | API MiB |\n|---|---|---|---|---|---|`);
  for (const d of reports) console.log(`| ${d.report} | ${d.status} | ${d.firstMs} | ${d.allMs} | ${d.mib} | ${d.memoryMib} |`);
  const file = process.argv.indexOf("--json");
  if (file > 0) writeFileSync(process.argv[file + 1], `${JSON.stringify(result, null, 2)}\n`);
  if (steps.some((s) => s.failed)) process.exitCode = 1;
  if (process.env.KEEP) say(`left running: ${box} (DATABASE_URL=${env.DATABASE_URL})`);
} finally {
  agent.destroy();
  if (server && server.exitCode === null) {
    const ended = new Promise((r) => server.once("exit", r));
    server.kill("SIGTERM");
    await ended;
  }
  if (!process.env.KEEP) docker("stop", box);
}
