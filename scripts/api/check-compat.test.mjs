// SPDX-License-Identifier: AGPL-3.0-only
// Tests for scripts/api/check-compat.mjs: versions, the listing in current-state, the alpha and
// frozen rules, and the command against throwaway git repositories.
// Run: npm run test:scripts
/* global process */
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  SECTION, clientChangesSection, compareVersions, firstDeprecation, isListed, judge, listing, newestRelease, parseVersion, windowMet,
} from "./check-compat.mjs";

const SCRIPT = join(dirname(fileURLToPath(import.meta.url)), "check-compat.mjs");

test("release tags are ordered alpha < beta < rc < final, by number within each", () => {
  const tags = ["v0.1.0-alpha.2", "v0.1.0", "v0.1.0-rc.1", "v0.1.0-alpha.10", "v0.1.0-beta.1", "v0.2.0-alpha.1", "latest", "v1"];
  const sorted = tags.map(parseVersion).filter(Boolean).sort(compareVersions).map((v) => v.tag);
  assert.deepEqual(sorted, ["v0.1.0-alpha.2", "v0.1.0-alpha.10", "v0.1.0-beta.1", "v0.1.0-rc.1", "v0.1.0", "v0.2.0-alpha.1"]);
  assert.equal(newestRelease(tags).tag, "v0.2.0-alpha.1");
  assert.equal(newestRelease(["nightly"]), null);
  assert.deepEqual(parseVersion("v0.1.0-beta.3"), { tag: "v0.1.0-beta.3", major: 0, minor: 1, patch: 0, stage: "beta", n: 3 });
  assert.equal(parseVersion("v1.2.3").stage, "final");
});

const STATE = `# Current state

## What works

Text that names \`GET /api/v1/elsewhere\`.

## ${SECTION}

How to list a change: by its operation.

- **Sessions moved.** \`GET /api/v1/sessions\` → \`GET /api/v1/remote-sessions\`; \`DELETE /api/v1/sessions/<id>\` too.
- **Members answer \`items\`**: /api/v1/cluster/members.
- A shared shape changed: \`ErrorBody\`.

## Known limitations

- \`POST /api/v1/limits\`
`;

const change = (method, path, extra = {}) => ({ id: `${method} ${path} | k | w`, operation: `${method} ${path}`, method, path, kind: "operation-removed", where: "operation", message: "m", deprecated: false, ...extra });

test("the client-changes section is read up to the next heading", () => {
  const section = clientChangesSection(STATE);
  assert.match(section, /Sessions moved/);
  assert.doesNotMatch(section, /elsewhere|limits/);
  assert.equal(clientChangesSection("# Nothing here\n"), null);
});

test("a change is listed by its operation, with or without the method, by any parameter spelling, or by its schema", () => {
  const listed = listing(clientChangesSection(STATE));
  assert.equal(isListed(change("GET", "/api/v1/sessions"), listed), true);
  assert.equal(isListed(change("DELETE", "/api/v1/sessions/{id}"), listed), true, "<id> and {id} are the same parameter");
  assert.equal(isListed(change("POST", "/api/v1/sessions"), listed), false, "a method-qualified entry lists only that method");
  assert.equal(isListed(change("GET", "/api/v1/cluster/members"), listed), true, "a bare path lists every method");
  assert.equal(isListed(change("PATCH", "/api/v1/cluster/members"), listed), true);
  assert.equal(isListed(change("GET", "/api/v1/elsewhere"), listed), false, "only the section counts");
  assert.equal(isListed(change("POST", "/api/v1/limits"), listed), false);
  assert.equal(isListed(change("GET", "/api/v1/anything", { schema: "ErrorBody" }), listed), true, "a change inside a listed schema");
  assert.equal(isListed(change("GET", "/api/v1/remote"), listed), false, "a path prefix is not a listing");
});

test("before the first beta, an unlisted breaking change fails and a listed one passes", () => {
  const listed = listing(clientChangesSection(STATE));
  const verdicts = judge([change("GET", "/api/v1/sessions"), change("GET", "/api/v1/things")], { stage: "alpha", listing: listed });
  assert.deepEqual(verdicts.map((v) => [v.change.operation, v.ok]), [["GET /api/v1/sessions", true], ["GET /api/v1/things", false]]);
  assert.match(verdicts[1].reason, /not listed/);
});

const at = (tag, date) => ({ ...parseVersion(tag), date: new Date(date) });

test("a deprecated operation may break only after six months and two minor releases", () => {
  const since = at("v1.0.0", "2027-01-10T00:00:00Z");
  assert.equal(windowMet(since, at("v1.2.0", "2027-07-01T00:00:00Z"), new Date("2027-07-10T00:00:00Z")).ok, true);
  const tooSoon = windowMet(since, at("v1.2.0", "2027-07-01T00:00:00Z"), new Date("2027-07-09T00:00:00Z"));
  assert.equal(tooSoon.ok, false);
  assert.match(tooSoon.reason, /2027-07-10/);
  const oneMinor = windowMet(since, at("v1.1.3", "2027-09-01T00:00:00Z"), new Date("2027-12-01T00:00:00Z"));
  assert.equal(oneMinor.ok, false);
  assert.match(oneMinor.reason, /two minor releases/);
  assert.equal(windowMet(at("v0.1.0-beta.1", "2027-01-01T00:00:00Z"), at("v1.0.0", "2027-02-01T00:00:00Z"), new Date("2027-08-01T00:00:00Z")).ok, true, "a new major counts");
});

test("the deprecation starts at the oldest release that marked it, without a gap since", () => {
  const id = "GET /api/v1/old | operation-removed | operation";
  const history = [
    { ...at("v1.3.0", "2027-09-01"), deprecated: new Set([id]) },
    { ...at("v1.2.0", "2027-06-01"), deprecated: new Set([id]) },
    { ...at("v1.1.0", "2027-03-01"), deprecated: new Set() },
    { ...at("v1.0.0", "2027-01-01"), deprecated: new Set([id]) },
  ];
  assert.equal(firstDeprecation(id, history).tag, "v1.2.0");
  assert.equal(firstDeprecation("GET /api/v1/other | operation-removed | operation", history), null);
});

test("once a beta exists, a breaking change fails unless it was deprecated long enough, and is listed", () => {
  const listed = listing("- `GET /api/v1/old`\n- `GET /api/v1/recent`");
  const newest = at("v1.2.0", "2027-07-01T00:00:00Z");
  const now = new Date("2027-08-01T00:00:00Z");
  const old = change("GET", "/api/v1/old", { deprecated: true });
  const recent = change("GET", "/api/v1/recent", { deprecated: true });
  const unlisted = change("GET", "/api/v1/unlisted", { deprecated: true });
  const frozen = change("GET", "/api/v1/things");
  const deprecations = new Map([[old.id, at("v1.0.0", "2027-01-01T00:00:00Z")], [recent.id, at("v1.2.0", "2027-07-01T00:00:00Z")], [unlisted.id, at("v1.0.0", "2027-01-01T00:00:00Z")]]);
  const verdicts = judge([old, recent, unlisted, frozen], { stage: "frozen", listing: listed, deprecations, newest, now });
  assert.deepEqual(verdicts.map((v) => [v.change.path, v.ok]), [["/api/v1/old", true], ["/api/v1/recent", false], ["/api/v1/unlisted", false], ["/api/v1/things", false]]);
  assert.match(verdicts[3].reason, /frozen/);
  assert.match(verdicts[3].reason, /deprecated/);
  assert.match(verdicts[2].reason, /not listed/);
});

// ---- The command, against throwaway repositories ----

const DOC_PATH = "packages/api-client/openapi.json";
const STATE_PATH = "docs/architecture/current-state.md";
const apiDoc = (paths) => JSON.stringify({ openapi: "3.1.0", info: { title: "t", version: "v1" }, paths, components: { schemas: {} } }, null, 1);
const op = (extra = {}) => ({ get: { responses: { 200: { description: "Done." } }, ...extra } });
const stateWith = (entries) => `# Current state\n\n## ${SECTION}\n\nList each change by its operation.\n\n${entries}\n\n## Known limitations\n`;

function repo(t) {
  const dir = mkdtempSync(join(tmpdir(), "apelora-compat-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const env = { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" };
  const git = (args, date) => execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", ...args], {
    cwd: dir, env: date ? { ...env, GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date } : env, encoding: "utf8",
  });
  git(["init", "-q", "-b", "main"]);
  const write = (path, text) => { mkdirSync(dirname(join(dir, path)), { recursive: true }); writeFileSync(join(dir, path), text); };
  const commit = (paths, state, date, tag) => {
    write(DOC_PATH, apiDoc(paths));
    write(STATE_PATH, state);
    git(["add", "-A"]);
    git(["commit", "-q", "--allow-empty", "-m", "change"], date);
    if (tag) git(["tag", "-a", tag, "-m", tag], date);
  };
  const run = (...args) => {
    const r = spawnSync(process.execPath, [SCRIPT, ...args], { cwd: dir, env: { ...env, GITHUB_ACTIONS: "" }, encoding: "utf8" });
    return { code: r.status, out: r.stdout + r.stderr };
  };
  return { commit, write, run };
}

test("command: without a release tag there is nothing to compare", (t) => {
  const r = repo(t);
  r.commit({ "/api/v1/things": op() }, stateWith(""), "2026-12-01T00:00:00Z");
  const { code, out } = r.run();
  assert.equal(code, 0, out);
  assert.match(out, /no release tag/i);
});

test("command: an alpha baseline fails on an unlisted breaking change and passes once it is listed", (t) => {
  const r = repo(t);
  r.commit({ "/api/v1/sessions": op(), "/api/v1/remote-sessions": op() }, stateWith(""), "2026-12-01T00:00:00Z", "v0.1.0-alpha.1");
  r.commit({ "/api/v1/remote-sessions": op() }, stateWith(""), "2026-12-02T00:00:00Z");
  let { code, out } = r.run();
  assert.equal(code, 1, out);
  assert.match(out, /GET \/api\/v1\/sessions/);
  assert.match(out, /not listed/);
  assert.match(out, new RegExp(SECTION));

  r.write(STATE_PATH, stateWith("- **Sessions moved.** `GET /api/v1/sessions` → `GET /api/v1/remote-sessions`."));
  ({ code, out } = r.run());
  assert.equal(code, 0, out);
  assert.match(out, /1 breaking change/);

  ({ code, out } = r.run("--markdown"));
  assert.equal(code, 0, out);
  assert.match(out, /^- `GET \/api\/v1\/sessions`: the operation was removed$/m);
});

test("command: a beta baseline freezes the API; a removal of a long-deprecated operation passes", (t) => {
  const r = repo(t);
  const deprecated = { "/api/v1/old": op({ deprecated: true }), "/api/v1/things": op() };
  r.commit(deprecated, stateWith(""), "2027-01-05T00:00:00Z", "v0.1.0-beta.1");
  r.commit(deprecated, stateWith(""), "2027-08-01T00:00:00Z", "v0.3.0");
  r.commit({ "/api/v1/things": op() }, stateWith("- `GET /api/v1/old` was removed."), "2027-08-02T00:00:00Z");
  let { code, out } = r.run();
  assert.equal(code, 0, out);
  assert.match(out, /deprecated since v0\.1\.0-beta\.1/);

  r.write(DOC_PATH, apiDoc({}));
  ({ code, out } = r.run());
  assert.equal(code, 1, out);
  assert.match(out, /GET \/api\/v1\/things/);
  assert.match(out, /frozen/);
});
