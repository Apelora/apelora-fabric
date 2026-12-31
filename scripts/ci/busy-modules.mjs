// SPDX-License-Identifier: AGPL-3.0-only
/**
 * What modules use under load (issue #16): each in turn gets as many requests as one client can
 * send, a Debian module with one processor, over its cable, on the throwaway server of
 * install-guide.mjs. The client is often the limit, so the requests per second are not what the
 * module can do. The processor time of one request and the memory are what the sizing rules need.
 */
/* global clearInterval, setInterval */
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { randomBytes } from "node:crypto";

const SECONDS = 20;
const MIB = 1048576;

const one = (text, re, what) => {
  const m = re.exec(text);
  if (!m) throw new Error(`no ${what} in:\n${text.slice(-1500)}`);
  return Number(m[1]);
};

/** The loads. `count` reads how many requests were answered, and refuses a run with failures. */
export const LOADS = [
  {
    module: "nginx-01", what: "NGINX, its small start page, 50 connections kept open", unit: "request",
    run: `ab -q -k -c 50 -t ${SECONDS} -n 100000000 "http://$APELORA_SERVICE_NGINX_01/"`,
    count(out) {
      if (one(out, /^Failed requests:\s+(\d+)/m, "failed requests") || /^Non-2xx responses:/m.test(out)) throw new Error(`failed requests:\n${out}`);
      return one(out, /^Complete requests:\s+(\d+)/m, "complete requests");
    },
  },
  {
    module: "valkey-01", what: "Valkey, SET and GET of 100 bytes, 50 connections", unit: "command",
    run: "redis-benchmark -h \"$APELORA_SERVICE_VALKEY_01\" -c 50 -n 750000 -r 100000 -d 100 -t set,get --csv",
    count(out) {
      if (!/^"SET"/m.test(out) || !/^"GET"/m.test(out)) throw new Error(`no result:\n${out}`);
      return 2 * 750000;
    },
  },
  {
    module: "postgresql-01", what: "PostgreSQL, one row read by its key, 1,000,000 rows, 10 connections", unit: "query",
    before: "pgbench -h \"$APELORA_SERVICE_POSTGRESQL_01\" -U postgres -i -q -s 10 app 2>&1",
    run: `pgbench -h "$APELORA_SERVICE_POSTGRESQL_01" -U postgres -n -S -M prepared -c 10 -j 2 -T ${SECONDS} app 2>&1`,
    count: transactions,
  },
  {
    module: "postgresql-01", what: "PostgreSQL, a transaction with five changes and reads, 10 connections", unit: "transaction",
    run: `pgbench -h "$APELORA_SERVICE_POSTGRESQL_01" -U postgres -n -M prepared -c 10 -j 2 -T ${SECONDS} app 2>&1`,
    count: transactions,
  },
];

function transactions(out) {
  if (one(out, /^number of failed transactions: (\d+)/m, "failed transactions")) throw new Error(`failed transactions:\n${out}`);
  return one(out, /^number of transactions actually processed: (\d+)/m, "transactions");
}

/** Bytes of a control group that cannot be given back (`own`, with shared memory) and that can (`cache`). */
export function memory(stat) {
  const v = Object.fromEntries(stat.trim().split("\n").map((l) => l.split(" ")).map(([k, n]) => [k, Number(n)]));
  return { own: v.anon + v.kernel + v.shmem, cache: v.file - v.shmem };
}

/** One line of the table. */
export function row({ what, unit, count, seconds, cpu, idle, busy, cache }) {
  const mib = (n) => (n / MIB).toFixed(0);
  return `| ${what} | ${Math.round(count / seconds).toLocaleString("en")} per second | ${(cpu / count).toFixed(0)} µs per ${unit} | ${(cpu / 1e6 / seconds).toFixed(1)} | ${mib(idle)} MiB | ${mib(busy)} MiB | ${mib(cache)} MiB |`;
}

/** `deploy(modules)` deploys the design, or with [] removes it; `secret(name, value)` sets one. */
export async function busyModules({ app, project, deploy, secret, say }) {
  const password = randomBytes(24).toString("hex");
  secret("db-password", password);
  await deploy();
  const desk = `${app}-debian-01`;
  // The script goes in as standard input, so the password is in no command line and no error text.
  const inDesk = (script) => new Promise((resolve, reject) => {
    const p = spawn("incus", ["exec", "--project", project, desk, "--", "bash", "-euo", "pipefail", "-s"], { timeout: 300_000 });
    let out = "", err = "";
    p.stdout.setEncoding("utf8").on("data", (d) => { out += d; });
    p.stderr.setEncoding("utf8").on("data", (d) => { err += d; });
    p.on("error", reject);
    p.on("close", (code) => (code === 0 ? resolve(out) : reject(new Error(`${script.split("\n")[0]}: exit ${code}\n${(out + err).slice(-2000)}`))));
    p.stdin.end(`export PGPASSWORD=${password}\n{ ${script}\n} </dev/null\n`);
  });
  // pgbench comes with Debian's server package; the setting keeps a database from starting in the client.
  await inDesk("mkdir -p /etc/postgresql-common; echo 'create_main_cluster = false' >/etc/postgresql-common/createcluster.conf; for i in 1 2 3 4 5; do apt-get update -qq && break; sleep 3; done; DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends apache2-utils redis-tools postgresql >/dev/null");
  const rows = [];
  for (const l of LOADS) {
    const group = `/sys/fs/cgroup/lxc.payload.${project}_${app}-${l.module}`;
    const mem = () => memory(readFileSync(`${group}/memory.stat`, "utf8"));
    const cpu = () => Number(/^usage_usec (\d+)/m.exec(readFileSync(`${group}/cpu.stat`, "utf8"))[1]);
    const idle = mem().own;
    if (l.before) await inDesk(l.before);
    const from = { cpu: cpu(), at: Date.now() };
    let busy = 0;
    const timer = setInterval(() => { busy = Math.max(busy, mem().own); }, 500);
    let out;
    try { out = await inDesk(l.run); } finally { clearInterval(timer); }
    const seconds = (Date.now() - from.at) / 1000;
    rows.push(row({ ...l, count: l.count(out), seconds, cpu: cpu() - from.cpu, idle, busy, cache: mem().cache }));
    say(rows.at(-1));
  }
  await deploy([]);
  return `| Module under load | Answered | Processor time | CPUs busy | Own memory before | Own memory, highest | File cache |\n|---|---|---|---|---|---|---|\n${rows.join("\n")}`;
}
