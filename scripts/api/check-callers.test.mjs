// SPDX-License-Identifier: AGPL-3.0-only
// Tests for scripts/api/check-callers.mjs: finding API calls in shell scripts, Markdown guides
// and lab tests, and checking them against the API document.
// Run: npm run test:scripts
import { test } from "node:test";
import assert from "node:assert/strict";
import { callsIn, findings } from "./check-callers.mjs";

/** The calls in a file as `LINE METHOD PATH[ body]`, method `*` when the text does not say. */
const calls = (file, text) => callsIn(file, text).map((c) => `${c.line} ${c.method ?? "*"} ${c.path}${c.body ? " body" : ""}`);

test("shell: curl and wrapper calls, with the method from -X, data flags or -G", () => {
  const script = [
    "#!/usr/bin/env bash",
    "API=http://$APELORA_API_ADDR/api/v1",
    "api() { curl -sS -H @- -H 'Content-Type: application/json' \"$@\" <<<\"Authorization: Bearer $(cat \"$run/token\")\"; }",
    "st=$(api \"$API/jobs/$id\" | jq -r .status)",
    "res=$(api -X POST -H 'Idempotency-Key: demo-1' -d \"$body\" \"$API/applications/$APP/deployments\")",
    "api -d '{\"name\":\"x\"}' \"$API/machines\" >/dev/null",
    "api -G --data-urlencode status=failed \"${API}/jobs\"",
    "curl -sf -m 2 \"http://127.0.0.1:${api_port}/api/v1/health\" >\"$work/health.json\"",
    "n=$(api \"$API/applications/$(app_name \"$a\")/status\" | jq '[.items[]?] | length')",
  ].join("\n");
  assert.deepEqual(calls("scripts/x.sh", script), [
    "4 GET /api/v1/jobs/$id",
    "5 POST /api/v1/applications/$APP/deployments body",
    "6 POST /api/v1/machines body",
    "7 GET /api/v1/jobs",
    "8 GET /api/v1/health",
    "9 GET /api/v1/applications/$()/status",
  ]);
});

test("shell: continued lines, flags after the address, heredocs and comments", () => {
  const script = [
    "api() { curl -s \"$@\"; }",
    "json() { api \"$@\" -H 'Content-Type: application/json'; }",
    "cat <<EOF",
    "curl -X DELETE $API/not/a/call",
    "EOF",
    "# api -X POST http://127.0.0.1:8080/api/v1/machines/apelora-test-4/approve",
    "api -X DELETE \\",
    "  \"$API/applications/$app/volumes/$v?confirm=$(jq -rn --arg v \"$v\" '$v|@uri')\" >/dev/null",
    "json /api/v1/applications -X POST -d \"$(jq -n --arg name \"$APP\" \\",
    "  '{name: $name}')\" | jq '{name}'",
    "echo \"DRY-RUN GET /api/v1/health and https://studio.example.internal/\"",
  ].join("\n");
  assert.deepEqual(calls("scripts/x.sh", script), [
    "6 POST /api/v1/machines/apelora-test-4/approve",
    "8 DELETE /api/v1/applications/$app/volumes/$v",
    "9 POST /api/v1/applications body",
    "11 GET /api/v1/health",
  ]);
});

test("shell: a DELETE that sends a body is found", () => {
  const script = "api() { curl -s \"$@\"; }\napi -X DELETE -d \"{\\\"confirm\\\":\\\"$v\\\"}\" \"$API/applications/$app/volumes/$v\"";
  assert.deepEqual(calls("scripts/x.sh", script), ["2 DELETE /api/v1/applications/$app/volumes/$v body"]);
  assert.deepEqual(calls("scripts/x.sh", "curl -X DELETE --data-raw '{}' http://127.0.0.1:8080/api/v1/tokens/$id"), ["1 DELETE /api/v1/tokens/$id body"]);
});

test("markdown: shell blocks, inline curl commands, and operations named in the text", () => {
  const page = [
    "# A guide",
    "",
    "```sh",
    "api() {",
    "  local path=$1; shift",
    "  curl --fail-with-body -sS \"$APELORA_URL$path\" -H \"Authorization: Bearer $APELORA_TOKEN\" \"$@\"",
    "}",
    "```",
    "",
    "```sh",
    "api /api/v1/whoami | jq '{name}'",
    "api \"/api/v1/applications/$APP/archive\" -X POST -o /dev/null",
    "```",
    "",
    "| Revoke | `DELETE /api/v1/tokens/<id>` |",
    "| Evacuate | `curl -sS -d \"{\\\"confirm\\\":\\\"$MEMBER\\\"}\" -X POST \"$API/api/v1/cluster/members/$MEMBER/evacuate\"` |",
    "Under `/api/v1/identity/…` and `https://<console host>/api/v1/…`, and readiness at `/api/v1/ready`.",
    "Loki answers on http://127.0.0.1:3100/loki/api/v1/status/buildinfo.",
    "Preview with `GET /api/v1/applications/{name}/migration?target=<server>`.",
  ].join("\n");
  assert.deepEqual(calls("docs/guides/x.md", page), [
    "11 GET /api/v1/whoami",
    "12 POST /api/v1/applications/$APP/archive",
    "15 DELETE /api/v1/tokens/<id>",
    "16 POST /api/v1/cluster/members/$MEMBER/evacuate body",
    "17 * /api/v1/ready",
    "19 GET /api/v1/applications/{name}/migration",
  ]);
});

test("lab tests: the api() helper reads paths under /api/v1 with GET", () => {
  const spec = [
    "import { api } from \"./lab\";",
    "const s = await api<AppStatus>(`/applications/${app}/status`);",
    "const d = await api<{ application: { design: { publishedVersion: number | null } } }>(`/applications/${app}`);",
    "const c = await api<{ members: { name: string; status: string }[] }>(\"/cluster\");",
  ].join("\n");
  assert.deepEqual(calls("tests/lab/ui.spec.ts", spec), [
    "2 GET /api/v1/applications/${}/status",
    "3 GET /api/v1/applications/${}",
    "4 GET /api/v1/cluster",
  ]);
});

const DOC = {
  paths: {
    "/api/v1/health": { get: {} },
    "/api/v1/machines": { get: {}, post: {} },
    "/api/v1/machines/{name}/approve": { post: {} },
    "/api/v1/applications/{name}/volumes/{volume}": { delete: {}, patch: {} },
    "/api/v1/remote-sessions/{id}": { delete: {} },
  },
};

test("findings: unknown paths, methods the path does not take, and a DELETE with a body", () => {
  const found = findings([
    { file: "a.sh", line: 1, method: "GET", path: "/api/v1/health" },
    { file: "a.sh", line: 2, method: null, path: "/api/v1/machines/apelora-test-4/approve" },
    { file: "a.sh", line: 3, method: "GET", path: "/api/v1/machines/$name/approve" },
    { file: "a.sh", line: 4, method: "DELETE", path: "/api/v1/applications/$app/volumes/$v", body: true },
    { file: "b.md", line: 5, method: "DELETE", path: "/api/v1/sessions/{id}" },
    { file: "b.md", line: 6, method: "GET", path: "/api/v1/openapi.json" },
    { file: "b.md", line: 7, method: "GET", path: "/api/v1/remote-sessions/connect" },
    { file: "b.md", line: 8, method: "GET", path: "/api/v1/$path" },
  ], DOC);
  assert.deepEqual(found.map((f) => `${f.file}:${f.line} ${f.problem}`), [
    "a.sh:3 method",
    "a.sh:4 delete-body",
    "b.md:5 unknown",
  ]);
  assert.match(found[0].message, /POST/);
  assert.match(found[1].message, /confirm/);
});

test("a line marked api-check: ignore is skipped", () => {
  assert.deepEqual(calls("docs/guides/x.md", "The old `GET /api/v1/sessions` still answers. <!-- api-check: ignore -->"), []);
  assert.deepEqual(calls("scripts/x.sh", "curl \"$API/sessions\" # api-check: ignore"), []);
});
