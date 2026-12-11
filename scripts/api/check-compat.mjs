// SPDX-License-Identifier: AGPL-3.0-only
// The API compatibility rule of ADR 0024, decision 7, for CI and for release notes.
//
// Compares packages/api-client/openapi.json in the working tree with the one at the newest release
// tag merged into HEAD (scripts/api/openapi-diff.mjs lists the breaking changes), then applies the
// rule for where the project is:
//   - newest tag an alpha: breaking changes are allowed, and each must be listed in
//     docs/architecture/current-state.md under "API changes in the next release that clients must
//     make", by its operation (`DELETE /api/v1/sessions/{id}`, or the path alone for every method)
//     or by the schema it is in (`ClusterMembersReport`). That section feeds the release notes.
//   - newest tag a beta, rc or final version: /api/v1 is frozen. A breaking change passes only on
//     something the newest release marks `deprecated` (the operation, parameter or property),
//     whose deprecation was released at least six months before HEAD's commit and two minor
//     releases before the newest one, and it must be listed as above.
//
//   node scripts/api/check-compat.mjs              # the check (exit 1 on a change that breaks the rule)
//   node scripts/api/check-compat.mjs --report     # every breaking change, never fails
//   node scripts/api/check-compat.mjs --markdown   # the changes as a Markdown list, for release notes
//   options: --base <tag> (default: newest release tag merged into HEAD), --document <path>,
//            --state <path>, --now <ISO date> (default: HEAD's commit date)
// Tests: scripts/api/check-compat.test.mjs (npm run test:scripts). Guide: docs/development/CI.md.
/* global console, process */
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { compareDocuments, normalizePath } from "./openapi-diff.mjs";

export const SECTION = "API changes in the next release that clients must make";
const DOCUMENT = "packages/api-client/openapi.json";
const STATE = "docs/architecture/current-state.md";
const STAGES = { alpha: 0, beta: 1, rc: 2, final: 3 };

// ---- Versions ----

/** `v1.2.3` or `v1.2.3-alpha.4` (also beta, rc); null for any other tag. */
export function parseVersion(tag) {
  const m = /^v(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?$/.exec(tag);
  if (!m) return null;
  return { tag, major: +m[1], minor: +m[2], patch: +m[3], stage: m[4] ?? "final", n: m[5] === undefined ? 0 : +m[5] };
}

export function compareVersions(a, b) {
  return a.major - b.major || a.minor - b.minor || a.patch - b.patch || STAGES[a.stage] - STAGES[b.stage] || a.n - b.n;
}

/** The newest release among tag names (git's own version sort puts `v1.0.0` before `v1.0.0-rc.1`). */
export function newestRelease(tags) {
  return tags.map(parseVersion).filter(Boolean).sort(compareVersions).pop() ?? null;
}

// ---- The listing in current-state ----

/** The text of the client-changes section, up to the next heading of the same or a higher level. */
export function clientChangesSection(markdown) {
  const lines = markdown.split("\n");
  const start = lines.findIndex((l) => l.trim() === `## ${SECTION}`);
  if (start < 0) return null;
  const end = lines.findIndex((l, i) => i > start && /^#{1,2} /.test(l));
  return lines.slice(start + 1, end < 0 ? undefined : end).join("\n");
}

const pathKey = (path) => normalizePath(path.replace(/[?#].*$/, "").replace(/<[^>]*>/g, "{}").replace(/[.,:;]+$/, "").replace(/\/$/, ""));

/** The operations (`{ method | null, path }`) and schema names a section names. */
export function listing(text) {
  const operations = [];
  for (const m of (text ?? "").matchAll(/(?:\b(GET|PUT|POST|DELETE|PATCH|HEAD|OPTIONS)\s+)?(\/api\/v1\/[^\s`"'),;]*)/g)) {
    operations.push({ method: m[1] ?? null, path: pathKey(m[2]) });
  }
  const schemas = new Set([...(text ?? "").matchAll(/`([A-Z][A-Za-z0-9]*)`/g)].map((m) => m[1]));
  return { operations, schemas };
}

export function isListed(change, listed) {
  const path = pathKey(change.path);
  return listed.operations.some((o) => o.path === path && (o.method === null || o.method === change.method)) || (change.schema !== undefined && listed.schemas.has(change.schema));
}

// ---- The frozen rule ----

/** The oldest release that marked a change's subject deprecated, counting back from the newest without a gap. */
export function firstDeprecation(id, history) {
  let since = null;
  for (const release of history) {
    if (!release.deprecated.has(id)) break;
    since = release;
  }
  return since;
}

const addMonths = (date, months) => {
  const d = new Date(date);
  d.setUTCMonth(d.getUTCMonth() + months);
  return d;
};
const day = (date) => date.toISOString().slice(0, 10);

/** Decision 7: deprecated for at least six months and two minor releases. */
export function windowMet(since, newest, now) {
  const until = addMonths(since.date, 6);
  if (now < until) return { ok: false, reason: `deprecated since ${since.tag} (${day(since.date)}); it may break from ${day(until)}, six months later` };
  if (newest.major === since.major && newest.minor - since.minor < 2) {
    return { ok: false, reason: `deprecated since ${since.tag}; it may break once two minor releases have followed (v${since.major}.${since.minor + 2}.0)` };
  }
  return { ok: true, reason: `deprecated since ${since.tag} (${day(since.date)})` };
}

/**
 * A verdict per change: `{ change, ok, reason }`. `stage` is `alpha` (listing required) or
 * `frozen` (deprecated long enough and listed); `deprecations` maps a change id to the release
 * that first marked it deprecated.
 */
export function judge(changes, { stage, listing: listed, deprecations = new Map(), newest, now }) {
  return changes.map((change) => {
    const isOnList = isListed(change, listed);
    const notListed = "not listed";
    if (stage === "alpha") return { change, ok: isOnList, reason: isOnList ? "listed" : notListed };
    if (!change.deprecated) {
      return { change, ok: false, reason: `/api/v1 is frozen since the first beta, and ${newest.tag} does not mark this deprecated` };
    }
    const since = deprecations.get(change.id);
    if (!since) return { change, ok: false, reason: `/api/v1 is frozen, and no release before ${newest.tag} marked this deprecated` };
    const window = windowMet(since, newest, now);
    if (!window.ok) return { change, ok: false, reason: `/api/v1 is frozen: ${window.reason}` };
    return { change, ok: isOnList, reason: isOnList ? `${window.reason}; listed` : `${window.reason}, but ${notListed}` };
  });
}

/** How a change reads in a list. */
export function describeChange(change) {
  return change.where === "operation" || change.where.startsWith("error ") ? change.message : `${change.message} (${change.where})`;
}

/** The changes as a Markdown list grouped by operation, for release notes. */
export function markdown(changes) {
  const byOperation = new Map();
  for (const c of changes) byOperation.set(c.operation, [...(byOperation.get(c.operation) ?? []), describeChange(c)]);
  return [...byOperation].map(([op, texts]) => `- \`${op}\`: ${texts.join("; ")}`).join("\n");
}

// ---- The command ----

function git(args) {
  return execFileSync("git", args, { encoding: "utf8", maxBuffer: 64 << 20, stdio: ["ignore", "pipe", "pipe"] });
}

function releases() {
  const lines = git(["for-each-ref", "--merged", "HEAD", "--format=%(refname:short) %(creatordate:iso-strict)", "refs/tags/v*"]).split("\n").filter(Boolean);
  return lines.map((l) => {
    const [tag, date] = l.split(" ");
    const v = parseVersion(tag);
    return v && { ...v, date: new Date(date) };
  }).filter(Boolean).sort(compareVersions).reverse();
}

function documentAt(tag, path) {
  try {
    return JSON.parse(git(["show", `${tag}:${path}`]));
  } catch {
    return null;
  }
}

function option(argv, name) {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : undefined;
}

export function main(argv) {
  const documentPath = option(argv, "--document") ?? DOCUMENT;
  const statePath = option(argv, "--state") ?? STATE;
  const annotate = process.env.GITHUB_ACTIONS === "true";

  const all = releases();
  const baseTag = option(argv, "--base");
  const newest = baseTag ? all.find((r) => r.tag === baseTag) : all[0];
  if (!newest) {
    console.log(baseTag ? `${baseTag} is not a release tag merged into HEAD.` : "No release tag is merged into HEAD yet: nothing to compare the API document with.");
    return baseTag ? 2 : 0;
  }
  const before = documentAt(newest.tag, documentPath);
  if (!before) {
    console.log(`${newest.tag} has no ${documentPath}: nothing to compare with.`);
    return 0;
  }
  const after = JSON.parse(readFileSync(documentPath, "utf8"));
  const changes = compareDocuments(before, after);

  if (argv.includes("--markdown")) {
    console.log(changes.length ? markdown(changes) : `No breaking API changes since ${newest.tag}.`);
    return 0;
  }

  const stage = newest.stage === "alpha" ? "alpha" : "frozen";
  const rule = stage === "alpha"
    ? `${newest.tag} is an alpha: breaking changes are allowed, and each is listed for the release notes`
    : `${newest.tag} is a ${newest.stage === "final" ? "release" : newest.stage}: /api/v1 is frozen, and only what was deprecated long enough may break`;
  console.log(`API compatibility of ${documentPath} against ${newest.tag}. ${rule}.`);
  if (changes.length === 0) {
    console.log(`No breaking API changes since ${newest.tag}.`);
    return 0;
  }

  const section = clientChangesSection(readFileSync(statePath, "utf8"));
  if (section === null && !argv.includes("--report")) {
    console.log(`::error file=${statePath}::${statePath} has no "## ${SECTION}" section. Add it back (it may be empty): the breaking changes are listed there.`);
    return 1;
  }
  const listed = listing(section ?? "");

  // The frozen rule needs, for each deprecated change, the release that first marked it so.
  const deprecations = new Map();
  if (stage === "frozen") {
    const pending = changes.filter((c) => c.deprecated);
    const history = [];
    for (const release of all.filter((r) => compareVersions(r, newest) <= 0)) {
      if (pending.length === 0) break;
      const doc = release.tag === newest.tag ? before : documentAt(release.tag, documentPath);
      const ids = new Set(doc ? compareDocuments(doc, after).filter((c) => c.deprecated).map((c) => c.id) : []);
      history.push({ ...release, deprecated: ids });
      if (!pending.some((c) => ids.has(c.id))) break;
    }
    for (const c of pending) {
      const since = firstDeprecation(c.id, history);
      if (since) deprecations.set(c.id, since);
    }
  }
  const now = option(argv, "--now") ? new Date(option(argv, "--now")) : new Date(git(["log", "-1", "--format=%cI", "HEAD"]).trim());
  const verdicts = judge(changes, { stage, listing: listed, deprecations, newest, now });

  const failed = verdicts.filter((v) => !v.ok);
  const plural = (n) => `${n} breaking change${n === 1 ? "" : "s"}`;
  console.log(`${plural(changes.length)} since ${newest.tag}:`);
  for (const v of verdicts) console.log(`  ${v.ok ? "ok  " : "FAIL"}  ${v.change.operation}: ${describeChange(v.change)} — ${v.reason}`);
  if (argv.includes("--report") || failed.length === 0) return 0;

  for (const v of failed) {
    if (annotate) console.log(`::error file=${documentPath},title=Breaking API change::${v.change.operation}: ${describeChange(v.change)} (${v.reason})`);
  }
  console.log("");
  if (stage === "alpha") {
    console.log(`${plural(failed.length)} not listed. Until the first beta every breaking change is allowed, but must be listed in ${statePath} under "## ${SECTION}", by its operation (for example \`DELETE /api/v1/sessions/{id}\`, or the path alone for every method), with what a client must change. That section becomes the release notes' list. See docs/development/CI.md, "API compatibility".`);
  } else {
    console.log(`${plural(failed.length)} not allowed: /api/v1 is frozen (ADR 0024, decision 7). Keep the old behaviour, or mark the operation, parameter or property deprecated in a release and remove it once it has been deprecated for six months and two minor releases, listed in ${statePath} under "## ${SECTION}". See docs/development/CI.md, "API compatibility".`);
  }
  return 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) process.exitCode = main(process.argv.slice(2));
