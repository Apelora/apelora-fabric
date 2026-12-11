// SPDX-License-Identifier: AGPL-3.0-only
// Checks that our own callers of the API use operations that exist: every `/api/v1/...` path and
// method in scripts/ (curl calls and the shell functions that wrap curl), tests/lab (the `api()`
// helper), docs/runbooks and docs/guides (shell examples, inline curl commands, and operations
// named in the text as `METHOD /api/v1/...`) must be in packages/api-client/openapi.json, and no
// DELETE may send a body (the API takes a typed confirmation as `?confirm=<name>`; a body on a
// DELETE is refused or dropped, which is how ui-e2e.sh left volumes behind on 2026-12-11).
//
//   node scripts/api/check-callers.mjs        # exit 1 and file:line for each problem
//
// How a call is read:
//   - Shell (`.sh`, and `sh`/`bash` blocks and inline code starting with curl or a wrapper in
//     Markdown): a command run by curl, or by a function defined in the same file whose body runs
//     curl or another such function. The method comes from -X/--request, else POST when data is
//     sent (-d, --data*, --json, -F) without -G, else GET. `$API/...` is under /api/v1 unless the
//     file sets API to an address without it. Comments and heredoc bodies are not commands.
//   - Lab tests: `api(...)` and `api<T>(...)` with a literal path, GET, under /api/v1.
//   - Text anywhere (comments, messages, prose): `/api/v1/...` with the method just before it when
//     there is one; without one, any method will do. Paths with `…` are abbreviations and skipped.
//   - Placeholders (`$x`, `${x}`, `$(...)`, `<x>`, `{x}`) stand for any one path segment.
//   - A line containing `api-check: ignore` is skipped (for an old path named on purpose).
// Tests: scripts/api/check-callers.test.mjs (npm run test:scripts).
/* global console, process */
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const DOCUMENT = "packages/api-client/openapi.json";
const ROOTS = ["scripts", "tests/lab", "docs/runbooks", "docs/guides"];
const TEXT_FILE = /\.(sh|bash|md|ts|mts|mjs|js|py|ya?ml)$/;
/** The checks themselves (and their test fixtures). */
const SKIP = /^scripts\/api\//;
/** Served by the control plane but not described in the API document (services/control-plane/src/api.rs). */
export const OUTSIDE_DOCUMENT = ["GET /api/v1/openapi.json", "GET /api/v1/remote-sessions/connect"];
const IGNORE = "api-check: ignore";
const METHODS = "GET|HEAD|POST|PUT|PATCH|DELETE|OPTIONS";
const SHELL_LANGS = new Set(["sh", "bash", "shell", "zsh"]);
/** curl's short options that take the next word as their value. */
const TAKES_VALUE = "AbcCDeEHKmoPQrtuUwxyYz";

// ---- A small shell reader: commands as words with their offsets ----

function matchParen(src, j) {
  let depth = 1;
  while (j < src.length) {
    const c = src[j];
    if (c === "\\") j += 2;
    else if (c === "'") j = closeSingle(src, j);
    else if (c === '"') j = closeDouble(src, j + 1);
    else if (c === "(") { depth++; j++; }
    else if (c === ")") { if (--depth === 0) return j; j++; }
    else j++;
  }
  return src.length;
}

function closeSingle(src, j) {
  const k = src.indexOf("'", j + 1);
  return k < 0 ? src.length : k + 1;
}

/** The index after the `"` that closes a double-quoted string starting at `j`; `onSubst(from, to)` for each `$(...)` inside. */
function closeDouble(src, j, onSubst = () => {}) {
  while (j < src.length) {
    const c = src[j];
    if (c === "\\") j += 2;
    else if (c === '"') return j + 1;
    else if (c === "$" && src[j + 1] === "(") { const k = matchParen(src, j + 2); onSubst(j + 2, k); j = k + 1; }
    else if (c === "`") { const k = src.indexOf("`", j + 1); onSubst(j + 1, k < 0 ? src.length : k); j = k < 0 ? src.length : k + 1; }
    else j++;
  }
  return src.length;
}

/** The commands in shell text: `{ words: [{ text, start, end }] }`, offsets plus `base`. */
export function lexShell(src, base = 0, out = []) {
  let words = [];
  let word = null;
  const heredocs = [];
  let i = 0;
  const endWord = () => {
    if (word !== null) words.push({ text: src.slice(word, i), start: base + word, end: base + i });
    word = null;
  };
  const endCommand = () => {
    endWord();
    if (words.length) out.push({ words });
    words = [];
  };
  const nested = (from, to) => lexShell(src.slice(from, to), base + from, out);
  while (i < src.length) {
    const c = src[i];
    if (c === "\\" && src[i + 1] === "\n") { endWord(); i += 2; continue; }
    if (c === "\\") { word ??= i; i += 2; continue; }
    if (c === " " || c === "\t" || c === "\r") { endWord(); i++; continue; }
    if (c === "\n") {
      endCommand();
      i++;
      for (const h of heredocs.splice(0)) i = skipHeredoc(src, i, h);
      continue;
    }
    if (c === "#" && word === null) { while (i < src.length && src[i] !== "\n") i++; continue; }
    if (c === "'") { word ??= i; i = closeSingle(src, i); continue; }
    if (c === '"') { word ??= i; i = closeDouble(src, i + 1, nested); continue; }
    if (c === "`") { word ??= i; const k = src.indexOf("`", i + 1); const end = k < 0 ? src.length : k; nested(i + 1, end); i = end + 1; continue; }
    if (c === "$" && src[i + 1] === "(") { word ??= i; const k = matchParen(src, i + 2); nested(i + 2, k); i = k + 1; continue; }
    if (c === "$" && src[i + 1] === "{") { word ??= i; const k = src.indexOf("}", i + 2); i = k < 0 ? src.length : k + 1; continue; }
    if (src.startsWith("<<<", i)) { endWord(); i += 3; continue; }
    if (src.startsWith("<<", i)) {
      endWord();
      const m = /^<<(-?)[ \t]*(['"]?)([A-Za-z_][\w-]*)\2/.exec(src.slice(i));
      if (m) { heredocs.push({ delimiter: m[3], tabs: m[1] === "-" }); i += m[0].length; } else i += 2;
      continue;
    }
    if (";&|()".includes(c)) { endCommand(); i++; continue; }
    if (c === "<" || c === ">") { endWord(); i++; continue; }
    word ??= i;
    i++;
  }
  endCommand();
  return out;
}

function skipHeredoc(src, i, { delimiter, tabs }) {
  while (i < src.length) {
    let end = src.indexOf("\n", i);
    if (end < 0) end = src.length;
    const line = tabs ? src.slice(i, end).replace(/^\t+/, "") : src.slice(i, end);
    i = end + 1;
    if (line.trim() === delimiter) break;
  }
  return i;
}

/** A word with `$(...)` and backquoted parts as `$()` and the quotes removed. */
function plain(text) {
  let out = "";
  for (let i = 0; i < text.length;) {
    if (text[i] === "$" && text[i + 1] === "(") { out += "$()"; i = matchParen(text, i + 2) + 1; continue; }
    if (text[i] === "`") { const k = text.indexOf("`", i + 1); out += "$()"; i = k < 0 ? text.length : k + 1; continue; }
    if (text[i] === "\\" && i + 1 < text.length) { out += text[i + 1]; i += 2; continue; }
    if (text[i] !== '"' && text[i] !== "'") out += text[i];
    i++;
  }
  return out;
}

const SKIPPED_WORDS = new Set(["{", "}", "!", "if", "then", "else", "elif", "do", "while", "until", "time", "sudo", "env", "exec", "command"]);

/** curl's method and whether it sends data, from its arguments. */
function curlFlags(args) {
  const f = { method: null, data: false, get: false, head: false };
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === "-X" || a === "--request") f.method = args[++i]?.toUpperCase() ?? null;
    else if (/^-X[A-Za-z]+$/.test(a)) f.method = a.slice(2).toUpperCase();
    else if (a.startsWith("--request=")) f.method = a.slice(10).toUpperCase();
    else if (/^--(data|data-raw|data-binary|data-urlencode|data-ascii|json|form|form-string)$/.test(a)) { f.data = true; i++; }
    else if (/^--(data|data-raw|data-binary|data-urlencode|data-ascii|json|form|form-string)=/.test(a)) f.data = true;
    else if (a === "--get") f.get = true;
    else if (a === "--head") f.head = true;
    else if (/^-[A-Za-z]+$/.test(a)) {
      const letters = a.slice(1);
      if (letters.includes("G")) f.get = true;
      if (letters.includes("I")) f.head = true;
      const last = letters.at(-1);
      if (last === "d" || last === "F") { f.data = true; i++; }
      else if (TAKES_VALUE.includes(last)) i++;
    } else if (/^-[dF]./.test(a)) f.data = true;
  }
  return f;
}

function joinFlags(own, inner) {
  if (!inner) return own;
  return { method: own.method ?? inner.method, data: own.data || inner.data, get: own.get || inner.get, head: own.head || inner.head };
}

function methodOf(f) {
  if (f.method) return f.method;
  if (f.head) return "HEAD";
  return f.data && !f.get ? "POST" : "GET";
}

/** Shell functions (`name() { ... }`) whose body runs curl or another such function: name → curl flags they add. */
function shellWrappers(src) {
  const bodies = new Map();
  for (const m of src.matchAll(/(?:^|\n)[ \t]*(?:function[ \t]+)?([A-Za-z_][\w-]*)[ \t]*\(\)[ \t]*\{/g)) {
    let depth = 1;
    let j = m.index + m[0].length;
    while (j < src.length && depth > 0) {
      if (src[j] === "{") depth++;
      else if (src[j] === "}") depth--;
      j++;
    }
    bodies.set(m[1], src.slice(m.index + m[0].length, j - 1));
  }
  const wrappers = new Map();
  for (let changed = true; changed;) {
    changed = false;
    for (const [name, text] of bodies) {
      if (wrappers.has(name)) continue;
      for (const { words } of lexShell(text)) {
        const call = commandOf(words, wrappers);
        if (call) { wrappers.set(name, call.flags); changed = true; break; }
      }
    }
  }
  return wrappers;
}

function commandOf(words, wrappers) {
  let k = 0;
  while (k < words.length && (SKIPPED_WORDS.has(words[k].text) || /^[A-Za-z_]\w*=/.test(words[k].text))) k++;
  if (k >= words.length) return null;
  const name = plain(words[k].text);
  if (name !== "curl" && !wrappers.has(name)) return null;
  const args = words.slice(k + 1);
  return { args, flags: joinFlags(curlFlags(args.map((w) => plain(w.text))), wrappers.get(name)) };
}

/** Where `$API` points in this file: `/api/v1` unless the file sets API to an address without it. */
function apiBase(src) {
  const m = /(?:^|\n)[ \t]*(?:export[ \t]+)?API=["']?([^"'\s]*)/.exec(src);
  return !m || /\/api\/v1\/?$/.test(m[1]) ? "/api/v1" : "";
}

/** The API path a word addresses, or null. */
function pathOfWord(text, base) {
  const t = plain(text);
  const at = t.indexOf("/api/v1");
  if (at >= 0) {
    const before = t.slice(0, at);
    if (before === "" || /^https?:\/\/[^/]*$/.test(before) || /^\$\{?[A-Za-z_]\w*\}?$/.test(before)) return cleanPath(t.slice(at));
  }
  const m = /^\$\{?API\}?(\/.*)$/.exec(t);
  return m ? cleanPath(base + m[1]) : null;
}

function cleanPath(p) {
  return p.replace(/[?#].*$/, "").replace(/[.,:;]+$/, "").replace(/\/$/, "");
}

// ---- Calls in one file ----

function lineStarts(text) {
  const starts = [0];
  for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) starts.push(i + 1);
  return starts;
}

function lineAt(starts, offset) {
  let lo = 0;
  let hi = starts.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (starts[mid] <= offset) lo = mid;
    else hi = mid - 1;
  }
  return lo + 1;
}

function shellCalls(commands, wrappers, base) {
  const calls = [];
  for (const { words } of commands) {
    const call = commandOf(words, wrappers);
    if (!call) continue;
    for (const w of call.args) {
      const path = pathOfWord(w.text, base);
      if (!path) continue;
      calls.push({ offset: w.start, end: w.end, method: methodOf(call.flags), path, body: call.flags.data && !call.flags.get });
    }
  }
  return calls;
}

const PROSE = new RegExp(String.raw`(?:\b(${METHODS})[ \t]+)?(?:https?:\/\/[^\s\/\x60"'<>]+|\$\{?[A-Za-z_]\w*\}?|(?<![\w.:\/$}-]))(\/api\/v1(?:\/[^\s\x60"'|,;)\]]*)?)`, "gd");

/** Operations named in text: `/api/v1/...`, with a method just before it when there is one. */
function proseCalls(text, covered) {
  const calls = [];
  for (const m of text.matchAll(PROSE)) {
    const offset = m.indices[2][0];
    if (covered.some(([from, to]) => offset >= from && offset < to)) continue;
    if (/…|\.\.\./.test(m[2])) continue;
    const path = cleanPath(m[2]);
    if (path === "/api/v1") continue;
    calls.push({ offset, method: m[1] ?? null, path, body: false });
  }
  return calls;
}

/** `api(...)` and `api<T>(...)` with a literal path in the lab tests: GET under /api/v1. */
function labCalls(text) {
  const calls = [];
  for (const m of text.matchAll(/\bapi\s*(?=[<(])/g)) {
    let j = m.index + m[0].length;
    if (text[j] === "<") {
      let depth = 0;
      for (; j < text.length; j++) {
        if (text[j] === "<") depth++;
        else if (text[j] === ">" && --depth === 0) { j++; break; }
      }
    }
    const lit = /^\s*\(\s*(["'`])(\/[^"'`]*)\1/.exec(text.slice(j));
    if (!lit) continue;
    const offset = j + lit[0].indexOf(lit[2]);
    calls.push({ offset, end: offset + lit[2].length, method: "GET", path: cleanPath(`/api/v1${lit[2].replace(/\$\{[^}]*\}/g, "${}")}`), body: false });
  }
  return calls;
}

function markdownCalls(text) {
  const blocks = [];
  const spans = [];
  let fence = null;
  let offset = 0;
  for (const line of text.split("\n")) {
    const open = /^\s*(`{3,}|~{3,})\s*([\w-]*)/.exec(line);
    if (fence) {
      if (open && open[1][0] === fence.marker[0] && open[1].length >= fence.marker.length && !open[2]) {
        if (fence.shell) blocks.push({ start: fence.start, text: text.slice(fence.start, offset) });
        fence = null;
      }
    } else if (open) {
      fence = { marker: open[1], shell: SHELL_LANGS.has(open[2]), start: offset + line.length + 1 };
    } else {
      for (const m of line.matchAll(/`([^`]+)`/g)) spans.push({ start: offset + m.index + 1, text: m[1] });
    }
    offset += line.length + 1;
  }
  const wrappers = shellWrappers(blocks.map((b) => b.text).join("\n"));
  const base = apiBase(blocks.map((b) => b.text).join("\n"));
  const calls = [];
  for (const b of blocks) calls.push(...shellCalls(lexShell(b.text, b.start), wrappers, base));
  for (const s of spans) {
    const first = /^\s*(\S+)/.exec(s.text)?.[1];
    if (first === "curl" || wrappers.has(first)) calls.push(...shellCalls(lexShell(s.text, s.start), wrappers, base));
  }
  return calls;
}

/** The API calls in a file: `{ file, line, method (null: any), path, body }`. */
export function callsIn(file, text) {
  let calls = [];
  if (/\.(sh|bash)$/.test(file)) calls = shellCalls(lexShell(text), shellWrappers(text), apiBase(text));
  else if (file.endsWith(".md")) calls = markdownCalls(text);
  else if (file.startsWith("tests/lab/") && /\.ts$/.test(file)) calls = labCalls(text);
  const covered = calls.map((c) => [c.offset, c.end ?? c.offset + 1]);
  calls.push(...proseCalls(text, covered));
  const starts = lineStarts(text);
  const lines = text.split("\n");
  return calls
    .map((c) => ({ file, line: lineAt(starts, c.offset), method: c.method, path: c.path, body: c.body }))
    .filter((c) => !lines[c.line - 1].includes(IGNORE))
    .sort((a, b) => a.line - b.line);
}

// ---- Checking calls against the document ----

const isPlaceholder = (segment) => /[$<{*]/.test(segment) || segment.startsWith(":");
const segments = (path) => path.split("/").filter(Boolean);

function sameShape(template, path) {
  return template.length === path.length && template.every((t, i) => (t.startsWith("{") && t.endsWith("}")) || t === path[i] || isPlaceholder(path[i]));
}

/** Problems with the calls: `{ file, line, problem: unknown | method | delete-body, message }`. */
export function findings(calls, doc) {
  const operations = [];
  for (const [path, item] of Object.entries(doc.paths ?? {})) {
    for (const method of Object.keys(item ?? {})) {
      if (/^(get|put|post|delete|patch|head|options|trace)$/.test(method)) operations.push({ method: method.toUpperCase(), segments: segments(path), path });
    }
  }
  const outside = OUTSIDE_DOCUMENT.map((o) => {
    const [method, path] = o.split(" ");
    return { method, path };
  });
  const out = [];
  for (const call of calls) {
    const problem = (kind, message) => out.push({ file: call.file, line: call.line, problem: kind, message: `${call.method ?? ""}${call.method ? " " : ""}${call.path}: ${message}` });
    if (outside.some((o) => o.path === call.path && (call.method === null || call.method === o.method))) continue;
    if (!call.path.startsWith("/api/v1/")) {
      problem("unknown", "not under /api/v1 (where does $API point?)");
      continue;
    }
    const shaped = operations.filter((o) => sameShape(o.segments, segments(call.path)));
    if (shaped.length === 0) {
      problem("unknown", `no operation has this path in ${DOCUMENT}`);
      continue;
    }
    if (call.method && !shaped.some((o) => o.method === call.method)) {
      problem("method", `${shaped[0].path} takes ${[...new Set(shaped.map((o) => o.method))].join(", ")}, not ${call.method}`);
      continue;
    }
    if (call.method === "DELETE" && call.body) {
      problem("delete-body", "a DELETE must not send a body (-d, --data, --json, -F): proxies and clients drop it, and the API takes a confirmation as ?confirm=<name>");
    }
  }
  return out;
}

// ---- The command ----

export function main() {
  const files = execFileSync("git", ["ls-files", "--", ...ROOTS], { encoding: "utf8" }).split("\n").filter((f) => TEXT_FILE.test(f) && !SKIP.test(f));
  const doc = JSON.parse(readFileSync(DOCUMENT, "utf8"));
  const calls = files.flatMap((file) => callsIn(file, readFileSync(file, "utf8")));
  const found = findings(calls, doc);
  const annotate = process.env.GITHUB_ACTIONS === "true";
  console.log(`API callers: ${calls.length} uses of /api/v1 in ${new Set(calls.map((c) => c.file)).size} files under ${ROOTS.join(", ")}, checked against ${DOCUMENT}.`);
  for (const f of found) {
    console.log(`${f.file}:${f.line}: ${f.message}`);
    if (annotate) console.log(`::error file=${f.file},line=${f.line},title=API call::${f.message}`);
  }
  if (found.length === 0) {
    console.log("Every path and method exists, and no DELETE sends a body.");
    return 0;
  }
  console.log(`\n${found.length} problem${found.length === 1 ? "" : "s"}. Fix the caller (or the document, if the operation should exist). A line that names an old path on purpose can carry "${IGNORE}". See docs/development/CI.md, "API compatibility".`);
  return 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) process.exitCode = main();
