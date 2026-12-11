// SPDX-License-Identifier: AGPL-3.0-only
// Compares two OpenAPI 3.1 documents of the control plane and lists the changes that can break a
// client written against the older one: removed operations; request parameters and body
// properties that were removed, moved (between the JSON body, the query string and the headers),
// became required or are new and required; request types that accept less; response properties
// that were removed or became optional; response types that may now hold more (null included);
// removed enum values and one-of variants; success statuses that changed; and error codes
// (`error.code` in each response's description) that moved to another status or are no longer
// answered. Additions an existing client does not notice (operations, optional inputs, response
// properties, enum values, error statuses) are not reported.
//
// Operations are matched by method and path, with path parameters compared by position, so
// renaming `{id}` to `{name}` is not a change. `$ref`s are followed (cycles end), `allOf` parts are
// merged, a one-of with `null` is a nullable value, and a one-of of single string values (what the
// generator writes for a documented enum) is an enum.
//
// Used by scripts/api/check-compat.mjs; tests in openapi-diff.test.mjs.

const METHODS = ["get", "put", "post", "delete", "patch", "head", "options", "trace"];
const JSON_TYPE = "application/json";
const LOCATION = { body: "the JSON body", query: "the query string", header: "a header", cookie: "a cookie" };

/** A path with every parameter name replaced by `{}`: `/a/{id}` and `/a/{name}` are one path. */
export function normalizePath(path) {
  return path.replace(/\{[^}]*\}/g, "{}");
}

/** The breaking changes from `before` to `after`, in document order. */
export function compareDocuments(before, after) {
  const changes = [];
  const newOps = operations(after);
  for (const [key, old] of operations(before)) {
    const now = newOps.get(key);
    const report = reporter(changes, old);
    if (!now) {
      report("operation-removed", "operation", "the operation was removed", { deprecated: old.op.deprecated === true });
      continue;
    }
    compareInputs(before, after, old, now, report);
    compareResponses(before, after, old, now, report);
  }
  return changes;
}

function operations(doc) {
  const map = new Map();
  for (const [path, item] of Object.entries(doc.paths ?? {})) {
    for (const method of METHODS) {
      const op = item?.[method];
      if (!op) continue;
      const m = method.toUpperCase();
      map.set(`${m} ${normalizePath(path)}`, { method: m, path, op, shared: item.parameters ?? [] });
    }
  }
  return map;
}

function reporter(changes, old) {
  const operation = `${old.method} ${old.path}`;
  const opDeprecated = old.op.deprecated === true;
  return (kind, where, message, extra = {}) => {
    const deprecated = opDeprecated || extra.deprecated === true;
    changes.push({
      id: `${old.method} ${normalizePath(old.path)} | ${kind} | ${where}`,
      operation,
      method: old.method,
      path: old.path,
      kind,
      where,
      message,
      deprecated,
      ...(extra.schema ? { schema: extra.schema } : {}),
    });
  };
}

// ---- References ----

/** Follows `$ref`s within the document; `{ node, ref }` with the last component's name. */
function resolve(doc, node) {
  let ref = null;
  const seen = new Set();
  while (node && typeof node === "object" && typeof node.$ref === "string") {
    if (seen.has(node.$ref)) return { node: {}, ref };
    seen.add(node.$ref);
    ref = node.$ref.split("/").pop();
    node = pointer(doc, node.$ref);
  }
  return { node: node ?? {}, ref };
}

function pointer(doc, ref) {
  if (!ref.startsWith("#/")) return undefined;
  let node = doc;
  for (const raw of ref.slice(2).split("/")) {
    const part = raw.replace(/~1/g, "/").replace(/~0/g, "~");
    node = node?.[part];
    if (node === undefined) return undefined;
  }
  return node;
}

// ---- Inputs: parameters and the JSON body's top-level properties ----

function parameters(doc, entry) {
  const byKey = new Map();
  for (const raw of [...entry.shared, ...(entry.op.parameters ?? [])]) {
    const p = resolve(doc, raw).node;
    if (!p?.name || !p.in) continue;
    const name = p.in === "header" ? p.name.toLowerCase() : p.name;
    byKey.set(`${p.in}:${name}`, { in: p.in, name: p.name, required: p.required === true, schema: p.schema ?? {}, deprecated: p.deprecated === true });
  }
  return [...byKey.values()];
}

function requestBody(doc, entry) {
  if (!entry.op.requestBody) return null;
  const rb = resolve(doc, entry.op.requestBody).node;
  return { required: rb.required === true, content: rb.content ?? {} };
}

/** The body's top-level properties when it is a JSON object; otherwise null. */
function bodyProperties(doc, rb) {
  const schema = rb?.content?.[JSON_TYPE]?.schema;
  if (!schema) return null;
  const view = flatten(doc, schema);
  if (view.variants || !view.properties) return null;
  return [...view.properties].map(([name, s]) => ({ in: "body", name, required: view.required.has(name), schema: s, deprecated: resolve(doc, s).node.deprecated === true }));
}

function compareInputs(before, after, old, now, report) {
  const oldParams = parameters(before, old);
  const newParams = parameters(after, now);
  const oldBody = requestBody(before, old);
  const newBody = requestBody(after, now);

  // Path parameters by position: their names do not reach the client.
  const oldPath = oldParams.filter((p) => p.in === "path");
  const newPath = newParams.filter((p) => p.in === "path");
  const order = (entry) => [...entry.path.matchAll(/\{([^}]*)\}/g)].map((m) => m[1]);
  const oldOrder = order(old);
  const newOrder = order(now);
  oldOrder.forEach((name, i) => {
    const o = oldPath.find((p) => p.name === name);
    const n = newPath.find((p) => p.name === newOrder[i]);
    if (o && n) compareSchemas(before, after, o.schema, n.schema, "request", `path parameter ${i + 1} ({${newOrder[i]}})`, report, { deprecated: o.deprecated });
  });

  // The JSON body's top-level properties count as inputs (so a move between the body and the
  // query string is seen) when both bodies are objects, or one side has no body at all.
  const oldProps = bodyProperties(before, oldBody);
  const newProps = bodyProperties(after, newBody);
  const propsAsInputs = (oldProps || !oldBody) && (newProps || !newBody);
  const key = (p) => `${p.in}:${p.in === "header" ? p.name.toLowerCase() : p.name}`;
  const named = (p) => (p.in === "header" ? p.name.toLowerCase() : p.name);
  const oldInputs = [...oldParams.filter((p) => p.in !== "path"), ...(propsAsInputs ? oldProps ?? [] : [])];
  const newInputs = [...newParams.filter((p) => p.in !== "path"), ...(propsAsInputs ? newProps ?? [] : [])];
  const newByKey = new Map(newInputs.map((p) => [key(p), p]));
  const oldByKey = new Map(oldInputs.map((p) => [key(p), p]));
  const place = (p) => (p.in === "body" ? `request body: ${p.name}` : `${p.in === "header" ? "header" : `${p.in} parameter`} ${p.name}`);
  const moved = new Set();

  for (const o of oldInputs) {
    const n = newByKey.get(key(o));
    if (n) {
      if (!o.required && n.required) {
        report(o.in === "body" ? "request-property-required" : "request-parameter-required", place(o), `\`${o.name}\` is now required`, { deprecated: o.deprecated });
      }
      compareSchemas(before, after, o.schema, n.schema, "request", place(o), report, { deprecated: o.deprecated });
      continue;
    }
    const elsewhere = newInputs.find((p) => named(p) === named(o) && p.in !== o.in);
    if (elsewhere) {
      moved.add(key(elsewhere));
      report("request-parameter-moved", place(o), `\`${o.name}\` moved from ${LOCATION[o.in]} to ${LOCATION[elsewhere.in]}`, { deprecated: o.deprecated });
    } else if (o.in === "body") {
      report("request-property-removed", place(o), `request property \`${o.name}\` was removed`, { deprecated: o.deprecated });
    } else {
      report("request-parameter-removed", place(o), `${o.in === "header" ? "header" : `${o.in} parameter`} \`${o.name}\` was removed`, { deprecated: o.deprecated });
    }
  }
  for (const n of newInputs) {
    if (oldByKey.has(key(n)) || moved.has(key(n)) || !n.required) continue;
    // A body that is new is reported once, as a whole, below.
    if (n.in === "body" && !oldBody) continue;
    report(n.in === "body" ? "request-property-required" : "request-parameter-required", place(n), `\`${n.name}\` is new and required`);
  }

  // The body as a whole.
  if (newBody?.required && !oldBody?.required) {
    report("request-body-required", "request body", oldBody ? "the request body is now required" : "a request body is new and required");
  }
  if (oldBody && newBody) {
    for (const type of Object.keys(oldBody.content)) {
      if (!(type in newBody.content)) report("request-content-type-removed", "request body", `the request body no longer takes ${type}`);
    }
    const o = oldBody.content[JSON_TYPE]?.schema;
    const n = newBody.content[JSON_TYPE]?.schema;
    if (o && n && !propsAsInputs) compareSchemas(before, after, o, n, "request", "request body", report);
  }
}

// ---- Responses ----

const success = (status) => /^2\d\d$/.test(status);

/** `error.code` values listed in each response's description: `code → Set(status)`. */
function errorCodes(doc, responses) {
  const codes = new Map();
  for (const [status, raw] of Object.entries(responses ?? {})) {
    const description = resolve(doc, raw).node.description ?? "";
    const listed = /`error\.code`:([^\n]*)/.exec(description);
    if (!listed) continue;
    for (const m of listed[1].matchAll(/`([a-z0-9_]+)`/g)) {
      if (!codes.has(m[1])) codes.set(m[1], new Set());
      codes.get(m[1]).add(status);
    }
  }
  return codes;
}

function compareResponses(before, after, old, now, report) {
  const oldResponses = old.op.responses ?? {};
  const newResponses = now.op.responses ?? {};
  const oldSuccess = Object.keys(oldResponses).filter(success);
  const newSuccess = Object.keys(newResponses).filter(success);
  const removed = oldSuccess.filter((s) => !newSuccess.includes(s));
  for (const status of removed) {
    report("response-status-removed", `response ${status}`, `answered ${status}; now answers ${newSuccess.join(" or ") || "no success status"}`);
  }
  if (removed.length === 0) {
    for (const status of newSuccess.filter((s) => !oldSuccess.includes(s))) {
      report("response-status-added", `response ${status}`, `may now answer ${status} as well as ${oldSuccess.join(" or ")}`);
    }
  }

  const oldCodes = errorCodes(before, oldResponses);
  const newCodes = errorCodes(after, newResponses);
  const atStatus = (codes, status) => [...codes].filter(([, s]) => s.has(status)).map(([c]) => c);
  for (const [code, statuses] of oldCodes) {
    const nowStatuses = newCodes.get(code);
    const was = [...statuses].join(" or ");
    if (!nowStatuses) {
      const instead = [...statuses].flatMap((s) => atStatus(newCodes, s).filter((c) => !oldCodes.get(c)?.has(s)).map((c) => `\`${c}\``));
      report("error-code-removed", `error ${code}`, `\`${code}\` (${was}) is no longer answered${instead.length ? `; ${was} now answers ${instead.join(", ")}` : ""}`);
    }
    else if (![...statuses].every((s) => nowStatuses.has(s))) report("error-code-moved", `error ${code}`, `\`${code}\` now answers ${[...nowStatuses].join(" or ")} instead of ${was}`);
  }

  for (const status of Object.keys(oldResponses)) {
    if (!(status in newResponses)) continue;
    const o = resolve(before, oldResponses[status]).node.content ?? {};
    const n = resolve(after, newResponses[status]).node.content ?? {};
    for (const type of Object.keys(o)) {
      if (!(type in n)) report("response-content-type-removed", `response ${status}`, `no longer answers ${type}`);
    }
    if (o[JSON_TYPE]?.schema && n[JSON_TYPE]?.schema) {
      compareSchemas(before, after, o[JSON_TYPE].schema, n[JSON_TYPE].schema, "response", `response ${status}`, report);
    }
  }
}

// ---- Schemas ----

/**
 * A schema reduced to what the comparison needs: `types` (a Set, or null for any value),
 * `enum`, `format`, object `properties`/`required`, array `items`, map values (`additional`),
 * one-of `variants` (two or more non-null shapes), the last `ref` followed, and `deprecated`.
 */
function flatten(doc, schema, depth = 0) {
  const { node, ref } = resolve(doc, schema);
  const view = { types: null, enum: null, format: node.format ?? null, properties: null, required: new Set(), items: null, additional: null, variants: null, ref, deprecated: node.deprecated === true };
  if (depth > 20) return view;

  const addTypes = (types) => {
    if (types === null) return;
    view.types = view.types ?? new Set();
    for (const t of types) view.types.add(t);
  };
  if (typeof node.type === "string") addTypes([node.type]);
  if (Array.isArray(node.type)) addTypes(node.type);
  if (node.properties) {
    view.properties = new Map(Object.entries(node.properties));
    for (const r of node.required ?? []) view.required.add(r);
  }
  if (node.items) view.items = node.items;
  if (node.additionalProperties && typeof node.additionalProperties === "object") view.additional = node.additionalProperties;
  if (Array.isArray(node.enum)) view.enum = node.enum;
  if ("const" in node) view.enum = [node.const];

  for (const part of node.allOf ?? []) merge(view, flatten(doc, part, depth + 1));

  const alternatives = node.oneOf ?? node.anyOf;
  if (alternatives) {
    const branches = alternatives.map((b) => flatten(doc, b, depth + 1));
    const isNull = (b) => b.types?.size === 1 && b.types.has("null") && !b.properties;
    const rest = branches.filter((b) => !isNull(b));
    if (branches.some(isNull)) addTypes(["null"]);
    const single = (b) => b.enum?.length === 1 && !b.properties && b.types && [...b.types].every((t) => t !== "object" && t !== "array");
    if (rest.length === 1) {
      merge(view, rest[0]);
      view.ref = view.ref ?? rest[0].ref;
    } else if (rest.length > 1 && rest.every(single)) {
      merge(view, { ...rest[0], enum: rest.flatMap((b) => b.enum) });
    } else if (rest.length > 1) {
      view.variants = rest;
    }
  }

  if (!view.types) {
    if (view.properties || view.additional) addTypes(["object"]);
    else if (view.items) addTypes(["array"]);
    else if (view.enum) addTypes(view.enum.map((v) => (v === null ? "null" : Number.isInteger(v) ? "integer" : typeof v)));
    else if (view.variants) view.types = new Set(view.variants.flatMap((v) => (v.types ? [...v.types] : [])));
  }
  if (view.enum?.includes(null)) {
    view.enum = view.enum.filter((v) => v !== null);
    addTypes(["null"]);
  }
  return view;
}

function merge(into, part) {
  if (part.types) {
    into.types = into.types ?? new Set();
    for (const t of part.types) into.types.add(t);
  }
  if (part.properties) {
    into.properties = into.properties ?? new Map();
    for (const [k, v] of part.properties) into.properties.set(k, v);
  }
  for (const r of part.required) into.required.add(r);
  into.items = into.items ?? part.items;
  into.additional = into.additional ?? part.additional;
  into.enum = into.enum ?? part.enum;
  into.format = into.format ?? part.format;
  into.variants = into.variants ?? part.variants;
  into.deprecated = into.deprecated || part.deprecated;
}

/** Whether every value of type set `b` is a value of type set `a` (`null` = any). */
function covers(a, b) {
  if (a === null) return true;
  if (b === null) return false;
  return [...b].every((t) => a.has(t) || (t === "integer" && a.has("number")));
}

function describe(view) {
  if (view.types === null) return "any value";
  const types = [...view.types].map((t) => (t === view.format || !view.format || t === "null" ? t : `${t} (${view.format})`));
  return types.join(" or ");
}

/** The place of a property (`name`), array item (`[]`) or map value (`{}`) inside `where`. */
function child(where, part) {
  if (/^(request body|response [^:]+)$/.test(where)) return `${where}: ${part}`;
  return part === "[]" || part === "{}" ? `${where}${part}` : `${where}.${part}`;
}

const variantKey = (view, index) => {
  if (view.ref) return view.ref;
  for (const [name, schema] of view.properties ?? []) {
    const values = schema.enum ?? ("const" in schema ? [schema.const] : null);
    if (values?.length === 1) return `${name}=${values[0]}`;
  }
  return `#${index}`;
};

/**
 * Compares a value's schemas in one direction: `request` (the client sends it: the new schema
 * must accept everything the old one did) or `response` (the client reads it: the new schema
 * must not produce anything the old one could not).
 */
function compareSchemas(before, after, oldSchema, newSchema, direction, where, report, context = {}, seen = new Set(), depth = 0) {
  if (depth > 40) return;
  const o = flatten(before, oldSchema);
  const n = flatten(after, newSchema);
  if (o.ref && n.ref) {
    const pair = `${direction}|${o.ref}|${n.ref}`;
    if (seen.has(pair)) return;
    seen = new Set(seen).add(pair);
  }
  const schema = n.ref ?? context.schema;
  const deprecated = context.deprecated === true || o.deprecated;
  const say = (kind, message) => report(`${direction}-${kind}`, where, message, { deprecated, schema });
  const inner = { schema, deprecated };

  if (o.variants || n.variants) {
    const list = (v) => (v.variants ?? [v]).map((x, i) => [variantKey(x, i), x]);
    const newVariants = new Map(list(n));
    for (const [k, ov] of list(o)) {
      const nv = newVariants.get(k);
      if (!nv) {
        if (direction === "request" || o.variants) say("variant-removed", `the \`${k}\` form is no longer ${direction === "request" ? "accepted" : "answered"}`);
        continue;
      }
      compareViews(before, after, ov, nv, direction, where, report, inner, seen, depth, say);
    }
    if (direction === "response" && !o.variants && n.variants && list(n).length > 1) say("type-changed", "may now answer other forms");
    return;
  }
  compareViews(before, after, o, n, direction, where, report, inner, seen, depth, say);
}

function compareViews(before, after, o, n, direction, where, report, context, seen, depth, say) {
  const narrower = direction === "request" ? !covers(n.types, o.types) : !covers(o.types, n.types);
  const formatChanged = o.format && n.format && o.format !== n.format;
  if (narrower || formatChanged) {
    say("type-changed", `${describe(o)} → ${describe(n)}`);
    return;
  }

  if (o.enum && n.enum) {
    const gone = o.enum.filter((v) => !n.enum.includes(v));
    if (gone.length) say("enum-value-removed", `no longer ${direction === "request" ? "accepts" : "answers"} ${gone.map((v) => `\`${v}\``).join(", ")}`);
  } else if (!o.enum && n.enum && direction === "request") {
    say("type-changed", `now accepts only ${n.enum.map((v) => `\`${v}\``).join(", ")}`);
  }

  if (o.properties && n.properties) {
    for (const [name, os] of o.properties) {
      const ns = n.properties.get(name);
      const propDeprecated = context.deprecated || resolve(before, os).node.deprecated === true;
      const place = child(where, name);
      if (!ns) {
        report(`${direction}-property-removed`, place, `${direction} property \`${name}\` was removed`, { deprecated: propDeprecated, schema: n.ref ?? context.schema });
        continue;
      }
      if (direction === "response" && o.required.has(name) && !n.required.has(name)) {
        report("response-property-optional", place, `\`${name}\` may now be absent`, { deprecated: propDeprecated, schema: n.ref ?? context.schema });
      }
      if (direction === "request" && !o.required.has(name) && n.required.has(name)) {
        report("request-property-required", place, `\`${name}\` is now required`, { deprecated: propDeprecated, schema: n.ref ?? context.schema });
      }
      compareSchemas(before, after, os, ns, direction, place, report, { schema: n.ref ?? context.schema, deprecated: propDeprecated }, seen, depth + 1);
    }
    if (direction === "request") {
      for (const [name] of n.properties) {
        if (!o.properties.has(name) && n.required.has(name)) {
          report("request-property-required", child(where, name), `\`${name}\` is new and required`, { schema: n.ref ?? context.schema });
        }
      }
    }
  }
  const inner = { schema: n.ref ?? context.schema, deprecated: context.deprecated };
  if (o.items && n.items) compareSchemas(before, after, o.items, n.items, direction, child(where, "[]"), report, inner, seen, depth + 1);
  if (o.additional && n.additional) compareSchemas(before, after, o.additional, n.additional, direction, child(where, "{}"), report, inner, seen, depth + 1);
}
