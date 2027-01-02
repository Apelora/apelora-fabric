// SPDX-License-Identifier: AGPL-3.0-only
// Installs the newest published release by the installation guides' own commands (issue #17), on a
// throwaway machine: a real Incus with OVN on it (one server, the guides' trial layout) and a
// clean Debian 13 virtual machine as the Apelora host. Each guide is one shell session per
// machine, as for a person who copies the blocks in order, and every answer is compared with what
// the guide calls good. Then it checks the running services and both sites, runs preflight and
// follows the first-application tutorial in a browser (tests/lab/first-application.spec.ts).
// The layout "upgrade" starts from the newest release with fewer changes to the tables, and while that application runs
// it follows the upgrade page: to the newest, back, back with a database restore, and up again.
//
// It changes the machine it runs on, so it refuses to run unless APELORA_THROWAWAY=1.
// CI: .github/workflows/install-guide.yml. Needs root, Node, gh, and Playwright's Chromium.
/* global Buffer, clearTimeout, console, process, setTimeout */
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pair, shellBlocks, withRelease, withValues } from "./guide-blocks.mjs";
import { busyModules } from "./busy-modules.mjs";
import { PLAN, UPGRADE } from "./install-guide-plan.mjs";

if (process.env.APELORA_THROWAWAY !== "1" || process.getuid?.() !== 0) {
  console.error("This changes the whole machine (Incus, OVN, a virtual machine). Run it as root on a throwaway machine with APELORA_THROWAWAY=1.");
  process.exit(2);
}

const HOST = "apelora-host";
/** Where PostgreSQL runs: "same-host", as the guide recommends, or "another-server", over TLS. "upgrade" is the same host, from an earlier release to the newest and back. */
const LAYOUT = process.env.LAYOUT || "same-host";
const OTHER = { "another-server": "PostgreSQL is on the Apelora host in this run", upgrade: "this run does not upgrade" };
if (LAYOUT !== "same-host" && !OTHER[LAYOUT]) throw new Error(`LAYOUT is same-host, ${Object.keys(OTHER).join(" or ")}, not ${LAYOUT}`);
const DB = LAYOUT === "another-server" ? "apelora-db" : HOST;
const STEP_MS = 6 * 60_000;
const run = mkdtempSync(join(tmpdir(), "install-guide-"));
const ctx = { member: "", tag: "", token: "", tokenId: "", deployId: "", adminId: "", measured: "", newest: "", previous: "", backup: "", host: "", database: "", passwords: "" };
const results = [];
const started = Date.now();
const say = (s) => console.log(`${new Date().toISOString().slice(11, 19)} ${s}`);
const summary = (s) => { if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${s}\n`); };
const redact = (s) => [ctx.token, ...ctx.passwords.split("\n")].filter(Boolean).reduce((t, secret) => t.replaceAll(secret, "…"), s);
const sh = (cmd, args, input) => execFileSync(cmd, args, { input, encoding: "utf8", timeout: STEP_MS, stdio: ["pipe", "pipe", "inherit"], maxBuffer: 64 << 20 });
const inMachine = (name, script, input) => sh("incus", ["exec", name, "--", "bash", "-euo", "pipefail", "-c", script], input);
const inHost = (script, input) => inMachine(HOST, script, input);
const fill = (s) => s.replace(/\{(member|host|database|tag|newest|previous|backup|tokenId|deployId|adminId)\}/g, (_, k) => ctx[k]);
/** What the guide calls good, with this run's values. A program reports its release without the tag's `v`. */
const expected = (g) => new RegExp(g.source.replace(/\{(tag|database|newest|previous)\}/g, (_, k) => (k === "tag" ? ctx.tag.slice(1) : ctx[k]).replaceAll(".", "\\.")), g.flags);
let shells;

/** One root shell that stays open, so that variables, the directory and the umask last from block to block. */
class Shell {
  constructor(name, cmd, args) {
    this.name = name;
    this.n = 0;
    this.out = "";
    this.p = spawn(cmd, args, { stdio: ["pipe", "pipe", "pipe"] });
    for (const s of [this.p.stdout, this.p.stderr]) s.setEncoding("utf8").on("data", (d) => { this.out += d; this.wake?.(); });
    this.p.on("exit", (code) => { this.ended = `the shell on ${name} ended with ${code}`; this.wake?.(); });
    this.p.stdin.write("export DEBIAN_FRONTEND=noninteractive\ncd /root\nmkdir -p /root/guide-blocks\n");
  }

  /** Runs a block as a file, so that a command in it cannot read the rest of the script. */
  async block(code, input = "") {
    const id = `${++this.n}`;
    const file = `/root/guide-blocks/${id}`;
    const b64 = (s) => Buffer.from(s).toString("base64");
    this.out = "";
    this.p.stdin.write(`(umask 077; echo ${b64(code)} | base64 -d >${file}.sh; echo ${b64(input)} | base64 -d >${file}.in)\n`);
    // ERR names a command that failed although the block went on. A person would see its message.
    this.p.stdin.write(`trap 'echo "@@failed: $BASH_COMMAND"' ERR\n. ${file}.sh <${file}.in 2>&1\ntrap - ERR\nrm -f ${file}.in\necho "@@end ${id}"\n`);
    const end = `@@end ${id}\n`;
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`no end after ${STEP_MS / 60_000} minutes; so far:\n${redact(this.out)}`)), STEP_MS);
      this.wake = () => {
        if (this.out.includes(end)) { clearTimeout(timer); resolve(); }
        else if (this.ended) { clearTimeout(timer); reject(new Error(`${this.ended}; its output:\n${redact(this.out)}`)); }
      };
      this.wake();
    });
    return this.out.slice(0, this.out.indexOf(end));
  }
}

const copies = {
  certificates() {
    for (const n of ["deploy", "admin"]) sh("incus", ["file", "pull", `${HOST}/root/apelora-incus/${n}.crt`, "/root/"]);
  },
  cluster() {
    sh("incus", ["file", "push", "/var/lib/incus/cluster.crt", `${HOST}/root/apelora-incus/cluster.crt`]);
  },
  attestations() {
    const names = inHost(`cd /root/apelora-${ctx.tag} && ls *.tar.gz`).trim().split("\n");
    for (const n of names) {
      sh("incus", ["file", "pull", `${HOST}/root/apelora-${ctx.tag}/${n}`, `${run}/${n}`]);
      sh("gh", ["attestation", "verify", `${run}/${n}`, "--repo", "Apelora/apelora-fabric"]);
      say(`     attested ${n}`);
    }
  },
};

const NAMES = "studio.example.internal console.example.internal";
const after = {
  /** Step 7.5: a trial without DNS records has both names in /etc/hosts on each machine whose browser is used. */
  names() {
    const address = ctx.host;
    appendFileSync("/etc/hosts", `${address} ${NAMES}\n`);
    inHost(`echo '${address} ${NAMES}' >>/etc/hosts`);
  },
  /** "Removing Apelora leaves your applications … on Incus", and nothing of Apelora on its host. */
  gone() {
    const left = inHost("ls -d /usr/local/bin/apelora-* /usr/local/sbin/apelora-* /usr/local/lib/apelora /etc/apelora /srv/apelora /var/lib/apelora* /etc/systemd/system/apelora-* 2>/dev/null || true; getent passwd apelora || true; systemctl list-units --all --plain --no-legend 'apelora-*'").trim();
    if (left) throw new Error(`the uninstalled host still has:\n${left}`);
    const kept = sh("incus", ["list", "--project", "apelora", "--format", "csv", "-c", "n"]).trim().split("\n");
    if (kept.length !== 2) throw new Error(`the application's two instances should still be there, found: ${kept.join(", ")}`);
    if (/apelora-(deploy|admin)/.test(sh("incus", ["config", "trust", "list", "--format", "csv"]))) throw new Error("Incus still trusts Apelora");
    say("nothing of Apelora is left on its host, Incus no longer trusts it, and the application's instances are still there");
  },
  /** The upgrade worked. Then a change that the backup, made during the upgrade, does not know. */
  async upgraded() {
    const last = await runs(ctx.newest, "Upgrade", true);
    ctx.backup = last.backup;
    if (!ctx.backup) throw new Error("the upgrade names no database backup");
    inHost(`set -a; . /etc/apelora/apelora.env; set +a; /usr/local/bin/apelora-control-plane token create --name ${MARK} --role fabric-admin >/dev/null 2>&1`);
    if (!marked()) throw new Error(`token list has no ${MARK}`);
  },
  async rolledBack() {
    await runs(ctx.previous, "Roll back, the database stays", true);
    if (!marked()) throw new Error("going back without a restore lost a change made after the upgrade");
    say("a change made with the newer release is still there");
  },
  async restored() {
    await runs(ctx.previous, "Restore the database from before the upgrade", false);
    if (marked()) throw new Error("the restored database has a change that was made after the backup");
    say("the database is the one from before the upgrade");
  },
  upgradedAgain: () => runs(ctx.newest, "Upgrade again, on the restored database", true),
};

const MARK = "after-the-backup";
/** How many changes to the tables the database has now. */
const tables = () => Number(inHost("runuser -u postgres -- psql -d apelora -tAc 'select count(*) from _sqlx_migrations'"));
const marked = () => inHost("set -a; . /etc/apelora/apelora.env; set +a; /usr/local/bin/apelora-control-plane token list").includes(MARK);
let watch = 0;
let processes = "";
let tablesBefore = 0;
const timed = [];
/** The first application's two instances, with the process each was started as: the same one means that nothing restarted it. */
const running = () => JSON.parse(sh("incus", ["list", "--project", "apelora", "--format", "json"])).filter((i) => i.name.startsWith("hello-web-")).map((i) => `${i.name} ${i.status} ${i.state?.pid}`).sort().join(", ");
/** This release runs and is healthy, and the application noticed nothing. Returns the upgrade command's last result. */
async function runs(tag, what, upgradedTables) {
  await until(`${tag} connected to Incus`, 120_000, () => {
    const h = JSON.parse(inHost("curl -fsS -m 5 -o /dev/null http://127.0.0.1:9471/readyz 2>/dev/null && curl -fsS -m 5 http://127.0.0.1:8080/api/v1/health 2>/dev/null || echo '{}'"));
    return h.version === tag.slice(1) && h.status === "ok" && h.incus?.connected === true;
  });
  const seconds = Math.round((Date.now() - watch) / 1000);
  await until("the first application", 120_000, () => {
    const items = api("GET", "/applications/hello-web/status").items;
    return items.length === 2 && items.every((i) => i.status === "Running");
  });
  if (running() !== processes) throw new Error(`the application's instances changed:\n  before: ${processes}\n  now:    ${running()}`);
  if (tables() > tablesBefore !== upgradedTables) throw new Error(`the database has ${tables()} changes to its tables; before the upgrade it had ${tablesBefore}`);
  const last = JSON.parse(inHost("cat /var/lib/apelora-upgrade/last.json"));
  timed.push(`| ${what} | ${tag} | ${tables()} | ${seconds} | ${what.startsWith("Restore") ? "" : last.secondsAway} |`);
  say(`${what}: ${tag} runs after ${seconds} s, and the application's instances are the same processes as before`);
  return last;
}

const before = {
  /** From here on, the newest release. */
  newest() { ctx.tag = ""; },
  stopwatch() { watch = Date.now(); },
  /** What the upgrade command otherwise gets from GitHub's API. Its checks stay the same. */
  carry() {
    const dir = mkdtempSync(join(run, "carried-"));
    const names = inHost(`cd /root/apelora-${ctx.newest} && ls`).trim().split("\n").filter((n) => /\.tar\.gz$|^SHA256SUMS-/.test(n));
    inHost("mkdir -p /root/carried");
    for (const n of names) {
      inHost(`cp /root/apelora-${ctx.newest}/${n} /root/carried/`);
      if (!n.endsWith(".tar.gz")) continue;
      sh("incus", ["file", "pull", `${HOST}/root/carried/${n}`, join(dir, n)]);
      const digest = sh("sha256sum", [join(dir, n)]).split(" ")[0];
      writeFileSync(join(dir, `${n}.jsonl`), sh("gh", ["api", `repos/Apelora/apelora-fabric/attestations/sha256:${digest}`, "--jq", ".attestations[].bundle | tojson"]));
      sh("incus", ["file", "push", join(dir, `${n}.jsonl`), `${HOST}/root/carried/${n}.jsonl`]);
    }
  },
  /** What the reader brings: a certificate for the database server from an authority of their own. */
  databaseCertificate() {
    const dir = mkdtempSync(join(run, "db-"));
    const at = (n) => join(dir, n);
    const openssl = (...args) => sh("openssl", args);
    writeFileSync(at("san"), "subjectAltName=DNS:db.example.internal\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n");
    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-subj", "/CN=Trial authority", "-keyout", at("ca.key"), "-out", at("db-ca.crt"));
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-subj", "/CN=db.example.internal", "-keyout", at("server.key"), "-out", at("server.csr"));
    openssl("x509", "-req", "-sha256", "-in", at("server.csr"), "-CA", at("db-ca.crt"), "-CAkey", at("ca.key"), "-CAcreateserial", "-days", "2", "-extfile", at("san"), "-out", at("server.crt"));
    for (const n of ["server.crt", "server.key"]) sh("incus", ["file", "push", at(n), `${DB}/root/${n}`]);
    sh("incus", ["file", "push", at("db-ca.crt"), `${HOST}/root/db-ca.crt`]);
    inHost(`echo '${ctx.database} db.example.internal' >>/etc/hosts`);
  },
  tutorial: () => browser("deploys"),
  /** While the application still runs: the installation check and the sizes. */
  async tidy() {
    if (LAYOUT === "upgrade") {
      processes = running();
      tablesBefore = tables();
      say(`before the upgrade: ${processes}`);
      for (const g of UPGRADE) await guide(g);
      ctx.measured = `| Step | Release that runs then | Changes to the tables | Seconds until it is healthy | API away, seconds |\n|---|---|---|---|---|\n${timed.join("\n")}`;
    }
    installed();
    if (LAYOUT === "same-host") ctx.measured = `Memory and disk with the first application running:\n\n${sizes()}\n\n${await idleContainers(20)}`;
    if (LAYOUT === "same-host" && process.env.MEASURE_BUSY === "1") ctx.measured += `\n\n${await busy()}`;
    browser("tidies up");
    const list = inHost("set -a; . /etc/apelora/apelora.env; set +a; /usr/local/bin/apelora-control-plane token list");
    ctx.tokenId = /([0-9a-f-]{36}).*first-admin/.exec(list)?.[1] ?? "";
    if (!ctx.tokenId) throw new Error("token list has no first-admin line");
  },
  uninstall() {
    const code = inHost(`curl -sk -o /dev/null -w '%{http_code}' -H @- https://console.example.internal/api/v1/whoami <<<'Authorization: Bearer ${ctx.token}'`);
    if (code !== "401") throw new Error(`the revoked token still answers ${code}`);
    say("the revoked token is refused (401)");
    for (const c of JSON.parse(sh("incus", ["config", "trust", "list", "--format", "json"]))) {
      if (c.name === "apelora-deploy") ctx.deployId = c.fingerprint;
      if (c.name === "apelora-admin") ctx.adminId = c.fingerprint;
    }
  },
};

function addressOf(name) {
  const vm = JSON.parse(sh("incus", ["list", name, "--format", "json"])).find((i) => i.name === name);
  const a = Object.entries(vm.state?.network ?? {}).filter(([n]) => n !== "lo").flatMap(([, n]) => n.addresses).find((x) => x.family === "inet" && x.scope === "global");
  if (!a) throw new Error(`${name} has no address`);
  return a.address;
}

/** After a failed download: which addresses the Apelora host and this machine get for GitHub, and whether each can connect. */
function reach() {
  const look = `for n in api.github.com github.com; do
    echo "$n: $(getent ahostsv4 $n | awk '{print $1}' | sort -u | xargs) $(curl -sS -o /dev/null -m 10 -w 'connected to %{remote_ip}, %{http_code}' https://$n/ 2>&1 | tr '\\n' ' ')"
  done; ip -4 route show default`;
  for (const [where, ask] of [["the Apelora host", () => inHost(look)], ["this machine", () => sh("bash", ["-c", look])]]) {
    try { say(`     from ${where}:\n${ask().trimEnd()}`); } catch (e) { say(`     from ${where}: ${e.message}`); }
  }
}

/** The part of the tutorial with this name. */
function browser(part) {
  const tokenFile = join(run, "token");
  writeFileSync(tokenFile, ctx.token, { mode: 0o600 });
  const env = { ...process.env, GUIDE_E2E: "1", GUIDE_TOKEN_FILE: tokenFile };
  execFileSync("npx", ["playwright", "test", "-c", "tests/lab/playwright.config.ts", "first-application", "--grep", part], { env, stdio: "inherit", timeout: 20 * 60_000 });
}

/** Waits until the machine is up, and makes it as bare as the guide allows. */
async function bare(name) {
  for (let i = 0; ; i++) {
    try { inMachine(name, "systemctl is-system-running --wait >/dev/null || true; getent hosts deb.debian.org >/dev/null"); break; } catch (e) {
      if (i > 60) throw e;
      await new Promise((r) => setTimeout(r, 2000));
    }
  }
  // The image has sudo; Debian's installer leaves it out when root gets a password.
  // The package refuses to go while root has no password, as in this image, unless it is forced.
  inMachine(name, "if command -v sudo >/dev/null; then SUDO_FORCE_REMOVE=yes DEBIAN_FRONTEND=noninteractive apt-get purge -y sudo >/dev/null; fi; if command -v sudo; then echo 'sudo is still there' >&2; exit 1; fi");
}

/**
 * The newest release, and the one an upgrade starts from: the newest one before it with fewer
 * changes to the tables, so that the upgrade has some to make. Without drafts and withdrawn ones.
 */
function releases() {
  const list = JSON.parse(sh("gh", ["release", "list", "--repo", "Apelora/apelora-fabric", "--limit", "20", "--json", "tagName,name,isDraft"]));
  const [newest, ...older] = list.filter((r) => !r.isDraft && !/withdrawn/i.test(r.name)).map((r) => r.tagName);
  ctx.newest = newest;
  if (LAYOUT !== "upgrade") return;
  const changes = (tag) => JSON.parse(sh("gh", ["api", `repos/Apelora/apelora-fabric/contents/crates/persistence/migrations?ref=${tag}`])).filter((f) => f.name.endsWith(".sql")).length;
  const now = changes(newest);
  ctx.previous = older.slice(0, 10).find((tag) => changes(tag) < now);
  if (!ctx.previous) throw new Error(`none of the ten releases before ${newest} has fewer changes to the tables`);
  say(`from ${ctx.previous} (${changes(ctx.previous)} changes to the tables) to ${newest} (${now})`);
}

async function machines() {
  ctx.member = sh("ip", ["-4", "route", "get", "1.1.1.1"]).match(/src (\S+)/)[1];
  say(`forming a cluster of one server on ${ctx.member}`);
  sh("incus", ["admin", "init", "--preseed"], `config:
  core.https_address: "[::]:8443"
  cluster.https_address: "${ctx.member}:8443"
cluster: {server_name: srv1, enabled: true}
storage_pools:
  - {name: local, driver: btrfs, config: {size: 30GiB}}
networks:
  - {name: incusbr0, type: bridge, config: {ipv4.address: auto, ipv6.address: none}}
profiles:
  - name: default
    devices:
      root: {type: disk, path: /, pool: local}
      eth0: {type: nic, name: eth0, network: incusbr0}
`);
  say("starting a clean Debian 13 machine for Apelora: 2 CPUs, 4 GiB of memory, 20 GiB of disk");
  sh("incus", ["launch", "images:debian/13", HOST, "--vm", "-c", "limits.cpu=2", "-c", "limits.memory=4GiB", "-d", "root,size=20GiB"]);
  if (DB !== HOST) sh("incus", ["launch", "images:debian/13", DB]);
  for (const name of new Set([HOST, DB])) await bare(name);
  ctx.host = addressOf(HOST);
  ctx.database = addressOf(DB);
  say(inHost('. /etc/os-release; echo "$PRETTY_NAME, $(uname -rm)"').trim());
}

async function guide({ guide: file, steps }) {
  for (const { block, step } of pair(shellBlocks(readFileSync(file, "utf8")), steps)) {
    const name = `${file.split("/").pop()}:${block.line} ${block.section || "values"}`;
    const skip = step.skip ?? (step.only && step.only !== LAYOUT ? OTHER[step.only] : "");
    if (step.before && !skip) await before[step.before]();
    if (skip) {
      say(`SKIP ${name}: ${skip}`);
      if (step.copy) copies[step.copy]();
      results.push({ file, section: block.section, line: block.line, state: "skipped", ms: 0, note: skip });
      continue;
    }
    const at = Date.now();
    const values = Object.fromEntries(Object.entries(step.values ?? {}).map(([k, v]) => [k, fill(v)]));
    const code = LAYOUT === "upgrade" && step.older ? fill(step.older) : withValues(step.release ? withRelease(block.code, ctx.newest) : block.code, values);
    const type = () => shells[step.on].block(code, step.input ? `${ctx[step.input]}\n` : "");
    let out = await type();
    if (step.again?.test(out)) {
      say(`${name}: no connection, trying once more in 30 s: ${step.again.exec(out)[0]}`);
      reach();
      await new Promise((r) => setTimeout(r, 30_000));
      out = await type();
    }
    if (step.otherwise?.when.test(out)) {
      say(`${name}: ${step.otherwise.why ?? `SKIP, ${step.otherwise.skip}`}`);
      if (step.otherwise.skip) {
        results.push({ file, section: block.section, line: block.line, state: "skipped", ms: 0, note: step.otherwise.skip });
        continue;
      }
      if (step.otherwise.before) before[step.otherwise.before]();
      out = await shells[step.on].block(fill(step.otherwise.code));
    }
    if (step.secret === "token") {
      ctx.token = /^apl_\S+$/m.exec(out)?.[0] ?? "";
      if (process.env.GITHUB_ACTIONS && ctx.token) console.log(`::add-mask::${ctx.token}`);
    }
    if (step.secret === "passwords") ctx.passwords = (out.match(/^[0-9a-f]{48}$/gm) ?? []).join("\n");
    ctx.tag ||= /^(v\d+\.\d+\.\d+\S*) (?:x86_64|aarch64)$/m.exec(out)?.[1] ?? "";
    const problems = out.split("\n").filter((l) => l.startsWith("@@failed: ")).map((l) => `failed: ${l.slice(10)}`);
    for (const g of step.good ?? []) {
      const re = expected(g);
      if (!re.test(out)) problems.push(`the answer is not what the guide calls good: ${re}`);
    }
    for (const b of step.bad ?? []) if (b.test(out)) problems.push(`the answer has ${b}`);
    if (step.secret && !ctx[step.secret]) problems.push(`no ${step.secret} in the answer`);
    const ms = Date.now() - at;
    results.push({ file, section: block.section, line: block.line, state: problems.length ? "FAILED" : "good", ms, note: problems.join("; ") });
    say(`${problems.length ? "FAIL" : "good"} ${name} on the ${step.on} (${(ms / 1000).toFixed(1)} s)`);
    if (step.secret && problems.length === 0) continue;
    const text = redact(out).trimEnd().split("\n");
    for (const l of problems.length ? text.slice(-80) : text.slice(-12)) console.log(`     | ${l.slice(0, 240)}`);
    if (problems.length) throw new Error(`${name}\n  ${redact(problems.join("\n  "))}`);
    if (step.then) await after[step.then]();
  }
}

function installed() {
  say("scripts/test-cluster/check-install.sh on the Apelora host");
  inHost("apt-get install -y python3 >/dev/null");
  console.log(sh("incus", ["exec", HOST, "--", "bash", "-s", "--", ctx.tag], readFileSync("scripts/test-cluster/check-install.sh", "utf8")));
}

/** What the installation uses while the first application runs, for the sizing rules (issue #16). */
function sizes() {
  const v = inHost(`rss() { awk '/^VmRSS/ {printf "%.0f", $2 / 1024}' "/proc/$(systemctl show -p MainPID --value "$1")/status"; }
    echo "$(rss apelora-control-plane)|$(rss apelora-deployment-worker)|$(ps -C postgres -o pss= | awk '{s += $1} END {printf "%.0f", s / 1024}')|$(free -m | awk '/^Mem/ {print $3}')|$(df -m --output=used / | tail -1 | tr -d ' ')|$(runuser -u postgres -- psql -tAc "select pg_database_size('apelora') / 1048576")"`).trim().split("|");
  return `| Control plane | Worker | PostgreSQL | Whole host, memory | Whole host, disk | Database |\n|---|---|---|---|---|---|\n| ${v.map((x) => `${x} MiB`).join(" | ")} |`;
}

/** One request to the installed API; the body goes in as standard input. */
function api(method, path, body) {
  const out = inHost(`curl -sSk --fail-with-body -X ${method} -H @<(echo 'Authorization: Bearer ${ctx.token}') -H 'Content-Type: application/json' ${body ? "--data-binary @-" : ""} https://console.example.internal/api/v1${path}`, body && JSON.stringify(body));
  return out ? JSON.parse(out) : null;
}
const idle = () => api("GET", "/jobs?limit=100").items.every((j) => !["pending", "running"].includes(j.status));
async function until(what, ms, ok) {
  for (const end = Date.now() + ms; !ok(); ) {
    if (Date.now() > end) throw new Error(`${what}: not after ${ms / 1000} s`);
    await new Promise((r) => setTimeout(r, 2000));
  }
}

/**
 * What an idle Debian system container costs a server, as measure.sh and measure-load.py count it:
 * the server's memory in use, and each container's own (anonymous and kernel) memory.
 */
async function idleContainers(count) {
  const used = () => Number(sh("free", ["-m"]).match(/^Mem:\s+\d+\s+(\d+)/m)[1]);
  const spec = { project: "", name: "", kind: "container", start: true, source: { protocol: "simplestreams", server: "https://images.linuxcontainers.org", alias: "debian/13" } };
  const body = { project: "apelora", document: { apiVersion: "fabric.apelora/v1alpha1", kind: "ApplicationAssembly" }, connections: [], removeMissing: true };
  const names = Array.from({ length: count }, (_, i) => `m-${i + 1}`);
  await until("the first application's jobs", 120_000, idle);
  const before = used();
  const at = Date.now();
  api("POST", "/applications/size/deployments", { ...body, modules: names.map((module) => ({ module, spec })) });
  await until(`${count} running containers`, 600_000, () => api("GET", "/applications/size/status").items.filter((i) => i.status === "Running").length === count);
  const took = (Date.now() - at) / 1000;
  await until("the deployment's jobs", 300_000, idle);
  await new Promise((r) => setTimeout(r, 30_000));
  const added = used() - before;
  const own = sh("bash", ["-c", "for f in /sys/fs/cgroup/lxc.payload.apelora_size-*/memory.stat; do awk '/^(anon|kernel) / {s += $2} END {printf \"%.1f\\n\", s / 1048576}' \"$f\"; done"]).trim().split("\n").map(Number).sort((a, b) => a - b);
  api("POST", "/applications/size/deployments", { ...body, modules: [] });
  await until("the containers' removal", 300_000, () => api("GET", "/applications/size/status").items.length === 0 && idle());
  if (own.length !== count) throw new Error(`measured ${own.length} of ${count} containers`);
  return `${count} idle Debian 13 containers: running after ${took.toFixed(0)} s; the server used ${added} MiB more (${(added / count).toFixed(0)} MiB each); a container's own memory ${own[0]} to ${own.at(-1)} MiB. Server: ${sh("nproc", []).trim()} CPUs (${/model name\s*: (.*)/.exec(readFileSync("/proc/cpuinfo", "utf8"))[1]}).`;
}

/** Modules at full load, in the application that the idle containers left behind. */
function busy() {
  const design = JSON.parse(sh("npx", ["tsx", "scripts/ci/busy-modules-design.ts", "size", "apelora"]));
  return busyModules({
    app: "size", project: "apelora", say,
    secret: (name, value) => api("PUT", `/applications/size/secrets/${name}`, { value }),
    async deploy(modules = design.modules) {
      api("POST", "/applications/size/deployments", { ...design, modules, connections: modules.length ? design.connections : [] });
      await until(`${modules.length} running modules`, 600_000, () => {
        const items = api("GET", "/applications/size/status").items;
        return items.length === modules.length && items.every((i) => i.status === "Running") && idle();
      });
    },
  });
}

function report(error, measured) {
  const by = new Map();
  for (const r of results) {
    const k = `${r.file.split("/").pop()} · ${r.section || "values"}`;
    const s = by.get(k) ?? { ms: 0, run: 0, skipped: 0, failed: 0 };
    s.ms += r.ms;
    s[r.state === "good" ? "run" : r.state === "skipped" ? "skipped" : "failed"]++;
    by.set(k, s);
  }
  summary(`## Installing ${ctx.tag || "a release"} by the guides, ${LAYOUT === "upgrade" ? `from ${ctx.previous} and back` : `PostgreSQL on ${DB === HOST ? "the same host" : "another server"}`}: ${error ? "FAILED" : "passed"}\n`);
  if (error) summary(`\`\`\`text\n${redact(String(error.message)).slice(0, 4000)}\n\`\`\`\n`);
  summary("| Section | Blocks run | Skipped | Failed | Seconds |\n|---|---|---|---|---|");
  for (const [k, s] of by) summary(`| ${k} | ${s.run} | ${s.skipped} | ${s.failed} | ${(s.ms / 1000).toFixed(0)} |`);
  if (measured) { summary(`\n${measured}`); console.log(measured); }
  say(`${error ? "FAILED" : "passed"} after ${((Date.now() - started) / 60_000).toFixed(1)} minutes`);
}

let failure;
try {
  releases();
  await machines();
  shells = { member: new Shell("the member", "bash", []), host: new Shell("the Apelora host", "incus", ["exec", HOST, "--", "bash"]) };
  // The same shell when it is the same machine: the passwords stay in it until step 5, as the guide says.
  shells.database = DB === HOST ? shells.host : new Shell("the database server", "incus", ["exec", DB, "--", "bash"]);
  for (const g of PLAN) await guide(g);
} catch (e) {
  failure = e;
  console.error(redact(String(e.stack ?? e)));
  try { console.error(redact(inHost("journalctl -u apelora-control-plane -u apelora-deployment-worker -n 60 --no-pager -o cat || true"))); } catch { /* the machine may not be there */ }
}
report(failure, ctx.measured);
process.exit(failure ? 1 : 0);
