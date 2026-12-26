// SPDX-License-Identifier: AGPL-3.0-only
/* global URL, console, fetch, performance, process, setTimeout */
// Two control plane processes behind the example NGINX configuration (infra/serve), under load:
// one is killed and started again, then the other is stopped cleanly and started again. Every
// request for something must be answered, and every deployment queued exactly once.
//
//   cargo build -p apelora-control-plane
//   docker compose -f infra/dev/compose.yaml up -d
//   node scripts/ops/test-load-balancer.mjs
//
// Runs on this machine only: a database of its own in the development PostgreSQL, the mock
// cluster, and NGINX in a container. No worker runs, so nothing is carried out.
import { execFileSync, spawn } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import https from "node:https";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../..", import.meta.url));
const binary = process.env.BINARY ?? `${repo}/target/debug/apelora-control-plane`;
const image = process.env.NGINX_IMAGE ?? "nginx:1.31.9-alpine";
const CLIENTS = 16;
const HOST = "console.example.internal";
const DB = "apelora-dev-db";
const name = `apelora_lb_${randomBytes(6).toString("hex")}`;
const linux = process.platform === "linux";
const run = mkdtempSync(join(tmpdir(), "apelora-lb-"));

const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const psql = (db, sql) => docker("exec", DB, "psql", "-U", "apelora", "-d", db, "-qtAc", sql);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const say = (line) => console.log(`${new Date().toTimeString().slice(0, 8)} ${line}`);
const freePort = () => new Promise((resolve, reject) => {
  const s = createServer().once("error", reject).listen(0, "127.0.0.1", () => {
    const { port } = s.address();
    s.close(() => resolve(port));
  });
});

const env = {
  PATH: process.env.PATH, RUST_LOG: "warn", APELORA_OUTBOX_SINK: "off", APELORA_IMAGE_CHECK_HOURS: "0",
  DATABASE_URL: `postgres://apelora:apelora-dev-only@127.0.0.1:15432/${name}`, APELORA_DEPLOY_PROJECTS: "apelora",
  APELORA_RATE_LIMIT_WRITES_PER_MIN: "0",
};

async function start(port) {
  const p = spawn(binary, [], { env: { ...env, APELORA_API_ADDR: `127.0.0.1:${port}` }, cwd: repo, stdio: ["ignore", "ignore", "inherit"] });
  for (let i = 0; i < 100; i++) {
    if (p.exitCode !== null) throw new Error("a control plane stopped at its start");
    if (await fetch(`http://127.0.0.1:${port}/api/v1/ready`).then((r) => r.ok, () => false)) return p;
    await wait(100);
  }
  throw new Error("a control plane does not get ready");
}
const end = (p, signal) => new Promise((r) => { if (p.exitCode !== null || p.signalCode) r(); else { p.once("exit", r); p.kill(signal); } });

/** The example configuration, with this run's ports, certificate and two processes. */
function configure(ports, listen) {
  mkdirSync(join(run, "serve"));
  const at = linux ? "127.0.0.1" : "host.docker.internal";
  let conf = readFileSync(`${repo}/infra/serve/apelora.conf`, "utf8");
  const change = (from, to) => {
    if (!conf.includes(from)) throw new Error(`infra/serve/apelora.conf has no "${from}" any more`);
    conf = conf.replaceAll(from, to);
  };
  change("    server 127.0.0.1:8080;\n", ports.map((p) => `    server ${at}:${p};\n`).join(""));
  change("listen 443 ssl;", `listen ${listen} ssl;`);
  conf = conf.replace(/^ *listen (80;|\[::\].*)$/gm, "").replace("    return 301", `    listen 127.0.0.1:${linux ? listen + 1 : 80};\n    return 301`);
  conf = conf.replace(/\/etc\/apelora\/tls\/\S+\.(crt|key);/g, "/etc/apelora/tls/web.$1;");
  writeFileSync(join(run, "serve/apelora.conf"), conf);
  for (const f of ["api-proxy.conf", "web-security-headers.conf"]) writeFileSync(join(run, "serve", f), readFileSync(`${repo}/infra/serve/${f}`));
  mkdirSync(join(run, "tls"));
  execFileSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "1", "-subj", `/CN=${HOST}`,
    "-addext", `subjectAltName=DNS:${HOST},DNS:studio.example.internal`, "-keyout", join(run, "tls/web.key"), "-out", join(run, "tls/web.crt")], { stdio: "ignore" });
}

const agent = new https.Agent({ keepAlive: true, maxSockets: CLIENTS });
let front, token, ca;
/** One request through NGINX: its status, or 0 without an answer. */
const ask = (method, path, headers = {}, body) => new Promise((resolve) => {
  const started = performance.now();
  const done = (status) => resolve({ status, ms: performance.now() - started });
  const req = https.request({ host: "127.0.0.1", port: front, servername: HOST, ca, agent, method, path: `/api/v1${path}`,
    headers: { host: HOST, authorization: `Bearer ${token}`, ...(body && { "content-type": "application/json" }), ...headers } }, (res) => {
    res.resume();
    res.on("end", () => done(res.statusCode));
    res.on("error", () => done(0));
  });
  req.setTimeout(100_000, () => req.destroy());
  req.on("error", () => done(0));
  req.end(body);
});

const deployment = JSON.stringify({
  project: "apelora", document: { apiVersion: "load-balancer-test" },
  modules: [{ module: "web", replicas: 1, availability: "stateless", spec: { project: "apelora", name: "web", kind: "container", start: true,
    source: { protocol: "simplestreams", server: "https://images.linuxcontainers.org", alias: "debian/13" } } }],
});
const seen = [];
let phase = "both run", running = true, sent = 0;

/** Reads, and in every fourth turn deploys a new application, again with the same key until it is accepted. */
async function client() {
  while (running) {
    for (const path of ["/whoami", "/applications", "/jobs"]) seen.push({ phase, kind: "read", ...(await ask("GET", path)) });
    const app = `lb-${sent++}`, key = randomUUID();
    for (let attempt = 1; ; attempt++) {
      const r = await ask("POST", `/applications/${app}/deployments`, { "idempotency-key": key }, deployment);
      seen.push({ phase, kind: attempt === 1 ? "change" : "change again", ...r });
      if (r.status === 200 || r.status === 202 || attempt === 20) break;
      await wait(200);
    }
    await wait(20);
  }
}

const processes = [];
let failed;
psql("postgres", `CREATE DATABASE ${name}`);
try {
  execFileSync(binary, ["migrate"], { env, cwd: repo, stdio: ["ignore", "ignore", "inherit"] });
  token = execFileSync(binary, ["token", "create", "--name", "lb", "--role", "fabric-admin", "--expires-in-days", "1"], { env, cwd: repo, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim().split("\n").at(-1);
  const ports = [await freePort(), await freePort()];
  processes.push(await start(ports[0]), await start(ports[1]));
  front = await freePort();
  configure(ports, linux ? front : 443);
  docker("run", "-d", "--rm", "--name", name, ...(linux ? ["--network", "host"] : ["-p", `127.0.0.1:${front}:443`]),
    "-v", `${run}/serve:/etc/apelora/serve:ro`, "-v", `${run}/tls:/etc/apelora/tls:ro`, "-v", `${run}/serve/apelora.conf:/etc/nginx/conf.d/default.conf:ro`, image);
  ca = readFileSync(join(run, "tls/web.crt"));
  for (let i = 0; (await ask("GET", "/ready")).status !== 200; i++) {
    if (i > 50) throw new Error(`NGINX does not answer:\n${docker("logs", name)}`);
    await wait(200);
  }
  const clients = Array.from({ length: CLIENTS }, client);
  const step = async (what, seconds, act) => {
    phase = what;
    say(what);
    await act?.();
    await wait(seconds * 1000);
  };
  await step("both run", 5);
  await step("the first is killed", 8, () => end(processes[0], "SIGKILL"));
  await step("the first runs again", 12, async () => { processes[0] = await start(ports[0]); });
  await step("the second is stopped cleanly", 8, () => end(processes[1], "SIGTERM"));
  await step("the second runs again", 12, async () => { processes[1] = await start(ports[1]); });
  running = false;
  await Promise.all(clients);

  console.log("\n| Phase | Requests | Reads failed | Changes failed at first | Slowest ms |\n|---|---|---|---|---|");
  const bad = (r) => r.status === 0 || r.status >= 400;
  for (const what of new Set(seen.map((r) => r.phase))) {
    const of = seen.filter((r) => r.phase === what);
    const count = (kind) => of.filter((r) => r.kind === kind && bad(r)).length;
    console.log(`| ${what} | ${of.length} | ${count("read")} | ${count("change")} | ${Math.round(of.reduce((m, r) => Math.max(m, r.ms), 0))} |`);
  }
  const codes = Object.entries(seen.filter(bad).reduce((all, r) => ({ ...all, [`${r.kind} ${r.status}`]: (all[`${r.kind} ${r.status}`] ?? 0) + 1 }), {}));
  console.log(`\nFailures by kind and status: ${codes.map(([k, n]) => `${k}: ${n}`).join(", ") || "none"}`);
  const twice = Number(psql(name, "SELECT count(*) FROM (SELECT a.name FROM applications a JOIN application_revisions r ON r.application_id = a.id GROUP BY a.name HAVING count(*) <> 1) x"));
  const jobs = psql(name, "SELECT count(*) || ' ' || count(DISTINCT payload->>'name') FROM jobs WHERE kind = 'instance.create'").split(" ").map(Number);
  console.log(`${sent} deployments asked for; ${jobs[0]} instances queued, ${jobs[0] - jobs[1]} of them twice; ${twice} applications with other than one revision.`);
  const readsFailed = seen.filter((r) => r.kind === "read" && bad(r)).length;
  failed = readsFailed > 0 || jobs[0] !== sent || jobs[1] !== sent || twice > 0;
  console.log(failed ? "FAILED" : "PASSED: every read was answered and every deployment queued once.");
} finally {
  running = false;
  agent.destroy();
  try { docker("rm", "-f", name); } catch { /* it never started */ }
  await Promise.all(processes.map((p) => end(p, "SIGTERM")));
  psql("postgres", `DROP DATABASE IF EXISTS ${name} WITH (FORCE)`);
  rmSync(run, { recursive: true, force: true });
}
process.exitCode = failed ? 1 : 0;
