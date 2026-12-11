// SPDX-License-Identifier: AGPL-3.0-only
// Tests for scripts/api/openapi-diff.mjs, on small hand-written API documents.
// Run: npm run test:scripts
import { test } from "node:test";
import assert from "node:assert/strict";
import { compareDocuments, normalizePath } from "./openapi-diff.mjs";

const doc = (paths, schemas = {}) => ({ openapi: "3.1.0", info: { title: "t", version: "v1" }, paths, components: { schemas } });
const ref = (name) => ({ $ref: `#/components/schemas/${name}` });
const body = (schema) => ({ content: { "application/json": { schema } } });
const ok = (schema, status = "200") => ({ [status]: { description: "Done.", ...body(schema) } });
const fails = (status, ...codes) => ({
  [status]: { description: `Refused. \`error.code\`: ${codes.map((c) => `\`${c}\``).join(", ")}.`, ...body(ref("ErrorBody")) },
});
const query = (name, required = false, schema = { type: "string" }) => ({ name, in: "query", required, schema });
const pathParam = (name, schema = { type: "string" }) => ({ name, in: "path", required: true, schema });
const object = (properties, required = []) => ({ type: "object", required, properties });
const ERROR_BODY = { ErrorBody: object({ error: { type: "string" } }, ["error"]) };

/** The changes between two documents as `KIND OPERATION @ WHERE` lines, sorted. */
const lines = (a, b) => compareDocuments(a, b).map((c) => `${c.kind} ${c.operation} @ ${c.where}`).sort();

test("identical documents have no breaking changes", () => {
  const d = doc({ "/api/v1/things": { get: { responses: ok(object({ name: { type: "string" } }, ["name"])) } } });
  assert.deepEqual(compareDocuments(d, JSON.parse(JSON.stringify(d))), []);
});

test("a removed operation is reported with its method and path", () => {
  const before = doc({
    "/api/v1/sessions/{id}": { delete: { parameters: [pathParam("id")], responses: { 204: { description: "Ended." } } } },
    "/api/v1/remote-sessions/{id}": {},
  });
  const after = doc({ "/api/v1/remote-sessions/{id}": { delete: { parameters: [pathParam("id")], responses: { 204: { description: "Ended." } } } } });
  const changes = compareDocuments(before, after);
  assert.equal(changes.length, 1);
  assert.equal(changes[0].kind, "operation-removed");
  assert.equal(changes[0].operation, "DELETE /api/v1/sessions/{id}");
  assert.equal(changes[0].method, "DELETE");
  assert.equal(changes[0].path, "/api/v1/sessions/{id}");
});

test("renaming a path parameter is not a change", () => {
  const before = doc({ "/api/v1/things/{id}": { get: { parameters: [pathParam("id")], responses: ok({ type: "string" }) } } });
  const after = doc({ "/api/v1/things/{name}": { get: { parameters: [pathParam("name")], responses: ok({ type: "string" }) } } });
  assert.deepEqual(lines(before, after), []);
  assert.equal(normalizePath("/api/v1/things/{name}/x/{id}"), "/api/v1/things/{}/x/{}");
});

test("additions that an existing client does not notice are not reported", () => {
  const before = doc({
    "/api/v1/things": {
      get: { parameters: [query("limit")], responses: ok(object({ state: { type: "string", enum: ["on", "off"] } }, ["state"])) },
      post: { requestBody: { ...body(object({ name: { type: "string" }, kind: { type: "string", enum: ["a"] } }, ["name"])), required: true }, responses: ok({ type: "string" }, "201") },
    },
  });
  const after = doc({
    "/api/v1/things": {
      get: {
        parameters: [query("limit"), query("after")],
        responses: ok(object({ state: { type: "string", enum: ["on", "off", "paused"] }, next: { type: ["string", "null"] } }, ["state"])),
      },
      post: {
        requestBody: { ...body(object({ name: { type: "string" }, kind: { type: "string", enum: ["a", "b"] }, note: { type: "string" } }, ["name"])), required: true },
        responses: { ...ok({ type: "string" }, "201"), ...fails(409, "already_exists") },
      },
    },
    "/api/v1/other": { get: { responses: ok({ type: "string" }) } },
  });
  assert.deepEqual(lines(before, after), []);
});

test("a response property that was removed is reported through $ref, with the schema it was in", () => {
  const before = doc({ "/api/v1/cluster/members": { get: { responses: ok(ref("Report")) } } }, {
    Report: object({ members: { type: "array", items: ref("Member") }, quorum: { type: "boolean" } }, ["members", "quorum"]),
    Member: object({ name: { type: "string" } }, ["name"]),
  });
  const after = doc({ "/api/v1/cluster/members": { get: { responses: ok(ref("Report")) } } }, {
    Report: object({ items: { type: "array", items: ref("Member") }, quorum: { type: "boolean" } }, ["items", "quorum"]),
    Member: object({ name: { type: "string" } }, ["name"]),
  });
  const changes = compareDocuments(before, after);
  assert.equal(changes.length, 1);
  assert.equal(changes[0].kind, "response-property-removed");
  assert.equal(changes[0].operation, "GET /api/v1/cluster/members");
  assert.equal(changes[0].where, "response 200: members");
  assert.equal(changes[0].schema, "Report");
  assert.match(changes[0].message, /`members`/);
});

test("a nested response property removed inside array items is located by its path", () => {
  const schemas = (memberProps) => ({ List: object({ items: { type: "array", items: ref("Member") } }, ["items"]), Member: object(memberProps, Object.keys(memberProps)) });
  const before = doc({ "/api/v1/members": { get: { responses: ok(ref("List")) } } }, schemas({ name: { type: "string" }, role: { type: "string" } }));
  const after = doc({ "/api/v1/members": { get: { responses: ok(ref("List")) } } }, schemas({ name: { type: "string" } }));
  assert.deepEqual(lines(before, after), ["response-property-removed GET /api/v1/members @ response 200: items[].role"]);
});

test("a response property that became optional or nullable is reported; for a request it is not", () => {
  const before = doc({
    "/api/v1/things": {
      get: { responses: ok(object({ id: { type: "string" }, size: { type: "integer" } }, ["id", "size"])) },
      put: { requestBody: { ...body(object({ size: { type: "integer" } }, ["size"])), required: true }, responses: { 204: { description: "Saved." } } },
    },
  });
  const after = doc({
    "/api/v1/things": {
      get: { responses: ok(object({ id: { type: "string" }, size: { type: ["integer", "null"] } }, ["size"])) },
      put: { requestBody: { ...body(object({ size: { type: ["integer", "null"] } }, [])), required: true }, responses: { 204: { description: "Saved." } } },
    },
  });
  assert.deepEqual(lines(before, after), [
    "response-property-optional GET /api/v1/things @ response 200: id",
    "response-type-changed GET /api/v1/things @ response 200: size",
  ]);
});

test("a nullable reference that may now be null is a response change; one that may no longer be null is not", () => {
  const nullable = { oneOf: [ref("Upgrade"), { type: "null" }] };
  const schemas = { Upgrade: object({ step: { type: "string" } }, ["step"]) };
  const strict = doc({ "/api/v1/cluster": { get: { responses: ok(object({ upgrade: ref("Upgrade") }, ["upgrade"])) } } }, schemas);
  const loose = doc({ "/api/v1/cluster": { get: { responses: ok(object({ upgrade: nullable }, ["upgrade"])) } } }, schemas);
  assert.deepEqual(lines(strict, loose), ["response-type-changed GET /api/v1/cluster @ response 200: upgrade"]);
  assert.deepEqual(lines(loose, strict), []);
});

test("request parameters and properties that became required, or are new and required, are reported", () => {
  const before = doc({
    "/api/v1/things": {
      get: { parameters: [query("project")], responses: ok({ type: "string" }) },
      post: { requestBody: { ...body(object({ name: { type: "string" }, size: { type: "integer" } }, ["name"])), required: true }, responses: ok({ type: "string" }, "201") },
    },
  });
  const after = doc({
    "/api/v1/things": {
      get: { parameters: [query("project", true), query("sector", true)], responses: ok({ type: "string" }) },
      post: {
        requestBody: { ...body(object({ name: { type: "string" }, size: { type: "integer" }, owner: { type: "string" } }, ["name", "size", "owner"])), required: true },
        responses: ok({ type: "string" }, "201"),
      },
    },
  });
  assert.deepEqual(lines(before, after), [
    "request-parameter-required GET /api/v1/things @ query parameter project",
    "request-parameter-required GET /api/v1/things @ query parameter sector",
    "request-property-required POST /api/v1/things @ request body: owner",
    "request-property-required POST /api/v1/things @ request body: size",
  ]);
});

test("a request body that is now required is reported", () => {
  const before = doc({ "/api/v1/jobs/{id}/retry": { post: { parameters: [pathParam("id")], responses: ok({ type: "string" }, "202") } } });
  const after = doc({ "/api/v1/jobs/{id}/retry": { post: { parameters: [pathParam("id")], requestBody: { ...body(object({ reason: { type: "string" } }, ["reason"])), required: true }, responses: ok({ type: "string" }, "202") } } });
  assert.deepEqual(lines(before, after), ["request-body-required POST /api/v1/jobs/{id}/retry @ request body"]);
});

test("a request type that accepts less is reported; one that accepts more is not", () => {
  const op = (size, id) => doc({ "/api/v1/things/{id}": { patch: { parameters: [pathParam("id", id)], requestBody: { ...body(object({ size }, [])), required: true }, responses: { 204: { description: "Saved." } } } } });
  const before = op({ type: "integer" }, { type: "string" });
  assert.deepEqual(lines(before, op({ type: "number" }, { type: "string" })), []);
  assert.deepEqual(lines(before, op({ type: "string" }, { type: "string", format: "uuid" })), [
    "request-type-changed PATCH /api/v1/things/{id} @ request body: size",
  ]);
  assert.deepEqual(lines(before, op({ type: "integer" }, { type: "integer" })), [
    "request-type-changed PATCH /api/v1/things/{id} @ path parameter 1 ({id})",
  ]);
});

test("a confirmation moved from the JSON body to the query string is one move, not a removal and an addition", () => {
  const params = [pathParam("name"), pathParam("volume")];
  const before = doc({
    "/api/v1/applications/{name}/volumes/{volume}": {
      delete: { parameters: params, requestBody: { ...body(object({ confirm: { type: "string" } }, ["confirm"])), required: true }, responses: { 204: { description: "Deleted." } } },
    },
  });
  const after = doc({
    "/api/v1/applications/{name}/volumes/{volume}": { delete: { parameters: [...params, query("confirm", true)], responses: { 204: { description: "Deleted." } } } },
  });
  const changes = compareDocuments(before, after);
  assert.equal(changes.length, 1, JSON.stringify(changes, null, 1));
  assert.equal(changes[0].kind, "request-parameter-moved");
  assert.equal(changes[0].where, "request body: confirm");
  assert.match(changes[0].message, /JSON body/);
  assert.match(changes[0].message, /query string/);
});

test("removed request parameters and properties are reported", () => {
  const before = doc({ "/api/v1/things": { post: { parameters: [query("dryRun")], requestBody: { ...body(object({ name: { type: "string" }, labels: { type: "object", additionalProperties: { type: "string" } } }, ["name"])), required: true }, responses: ok({ type: "string" }, "201") } } });
  const after = doc({ "/api/v1/things": { post: { requestBody: { ...body(object({ name: { type: "string" } }, ["name"])), required: true }, responses: ok({ type: "string" }, "201") } } });
  assert.deepEqual(lines(before, after), [
    "request-parameter-removed POST /api/v1/things @ query parameter dryRun",
    "request-property-removed POST /api/v1/things @ request body: labels",
  ]);
});

test("removed enum values are reported for requests and responses; utoipa's one-of of single values counts as an enum", () => {
  const roleOld = { oneOf: [{ type: "string", enum: ["admin"], description: "All." }, { type: "string", enum: ["viewer"] }, { type: "string", enum: ["operator"] }] };
  const roleNew = { oneOf: [{ type: "string", enum: ["admin"], description: "All." }, { type: "string", enum: ["viewer"] }] };
  const build = (state, role) => doc({
    "/api/v1/things": {
      get: { responses: ok(object({ state }, ["state"])) },
      post: { requestBody: { ...body(object({ role }, ["role"])), required: true }, responses: ok({ type: "string" }, "201") },
    },
  });
  const before = build({ type: "string", enum: ["running", "stopped"] }, roleOld);
  const after = build({ type: "string", enum: ["started", "stopped"] }, roleNew);
  const changes = compareDocuments(before, after);
  assert.deepEqual(changes.map((c) => `${c.kind} ${c.where}`).sort(), [
    "request-enum-value-removed request body: role",
    "response-enum-value-removed response 200: state",
  ]);
  assert.match(changes.find((c) => c.kind === "response-enum-value-removed").message, /`running`/);
  assert.match(changes.find((c) => c.kind === "request-enum-value-removed").message, /`operator`/);
});

test("a success status that changed is reported once; a new success status is reported", () => {
  const build = (responses) => doc({ "/api/v1/things/{id}": { delete: { parameters: [pathParam("id")], responses } } });
  assert.deepEqual(lines(build(ok({ type: "string" })), build({ 204: { description: "Deleted." } })), [
    "response-status-removed DELETE /api/v1/things/{id} @ response 200",
  ]);
  assert.match(compareDocuments(build(ok({ type: "string" })), build({ 204: { description: "Deleted." } }))[0].message, /204/);
  assert.deepEqual(lines(build({ 204: { description: "Deleted." } }), build({ 204: { description: "Deleted." }, ...ok({ type: "string" }, "202") })), [
    "response-status-added DELETE /api/v1/things/{id} @ response 202",
  ]);
});

test("an error code that moved to another status, or is no longer answered, is reported", () => {
  const before = doc({
    "/api/v1/approvals": { post: { responses: { ...ok({ type: "string" }, "201"), ...fails(409, "conflict"), ...fails(429, "rate_limited", "too_many_open_requests") } } },
    "/api/v1/sectors": { post: { responses: { ...ok({ type: "string" }, "201"), ...fails(409, "sector_exists"), ...fails(503, "no_database", "store_unavailable") } } },
  }, ERROR_BODY);
  const after = doc({
    "/api/v1/approvals": { post: { responses: { ...ok({ type: "string" }, "201"), ...fails(409, "conflict", "too_many_open_requests"), ...fails(429, "rate_limited") } } },
    "/api/v1/sectors": { post: { responses: { ...ok({ type: "string" }, "201"), ...fails(409, "already_exists"), ...fails(503, "database_not_configured", "store_unavailable") } } },
  }, ERROR_BODY);
  assert.deepEqual(lines(before, after), [
    "error-code-moved POST /api/v1/approvals @ error too_many_open_requests",
    "error-code-removed POST /api/v1/sectors @ error no_database",
    "error-code-removed POST /api/v1/sectors @ error sector_exists",
  ]);
  const moved = compareDocuments(before, after).find((c) => c.kind === "error-code-moved");
  assert.match(moved.message, /429/);
  assert.match(moved.message, /409/);
  const replaced = compareDocuments(before, after).find((c) => c.where === "error sector_exists");
  assert.match(replaced.message, /now answers `already_exists`/);
});

test("allOf parts are merged before comparing", () => {
  const schemas = (extra) => ({ Base: object({ id: { type: "string" } }, ["id"]), Thing: { allOf: [ref("Base"), object(extra, Object.keys(extra))] } });
  const before = doc({ "/api/v1/things": { get: { responses: ok(ref("Thing")) } } }, schemas({ name: { type: "string" } }));
  const after = doc({ "/api/v1/things": { get: { responses: ok(ref("Thing")) } } }, schemas({}));
  assert.deepEqual(lines(before, after), ["response-property-removed GET /api/v1/things @ response 200: name"]);
});

test("recursive schemas end, and a change inside one is reported once", () => {
  const schemas = (props) => ({ Node: object({ ...props, children: { type: "array", items: ref("Node") } }, ["children"]) });
  const before = doc({ "/api/v1/tree": { get: { responses: ok(ref("Node")) } } }, schemas({ label: { type: "string" } }));
  const after = doc({ "/api/v1/tree": { get: { responses: ok(ref("Node")) } } }, schemas({}));
  assert.deepEqual(lines(before, after), ["response-property-removed GET /api/v1/tree @ response 200: label"]);
});

test("one-of variants are matched by reference name and a removed variant is reported", () => {
  const schemas = { Mock: object({ kind: { type: "string", enum: ["mock"] } }, ["kind"]), Incus: object({ kind: { type: "string", enum: ["incus"] } }, ["kind"]) };
  const build = (variants) => doc({ "/api/v1/providers": { post: { requestBody: { ...body({ oneOf: variants }), required: true }, responses: ok({ type: "string" }, "201") } } }, schemas);
  assert.deepEqual(lines(build([ref("Mock"), ref("Incus")]), build([ref("Incus")])), [
    "request-variant-removed POST /api/v1/providers @ request body",
  ]);
  assert.deepEqual(lines(build([ref("Incus")]), build([ref("Mock"), ref("Incus")])), []);
});

test("changes to a deprecated operation, parameter or property say so", () => {
  const before = doc({
    "/api/v1/old": { get: { deprecated: true, responses: ok({ type: "string" }) } },
    "/api/v1/things": { get: { parameters: [{ ...query("legacy"), deprecated: true }], responses: ok(object({ old: { type: "string", deprecated: true }, kept: { type: "string" } }, ["old", "kept"])) } },
  });
  const after = doc({ "/api/v1/things": { get: { responses: ok(object({}, [])) } } });
  const byWhere = Object.fromEntries(compareDocuments(before, after).map((c) => [`${c.operation} @ ${c.where}`, c.deprecated]));
  assert.deepEqual(byWhere, {
    "GET /api/v1/old @ operation": true,
    "GET /api/v1/things @ query parameter legacy": true,
    "GET /api/v1/things @ response 200: old": true,
    "GET /api/v1/things @ response 200: kept": false,
  });
});

test("each change has a stable id made of its operation, kind and place", () => {
  const before = doc({ "/api/v1/sessions/{id}": { delete: { responses: { 204: { description: "Ended." } } } } });
  const [change] = compareDocuments(before, doc({}));
  assert.equal(change.id, "DELETE /api/v1/sessions/{} | operation-removed | operation");
});
