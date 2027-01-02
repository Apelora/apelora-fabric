// SPDX-License-Identifier: AGPL-3.0-only
// Reads the shell blocks of a guide, so that a test can run the commands people are told to run
// instead of a copy of them (scripts/ci/install-guide.mjs). Node's standard library only.

/**
 * Every ```sh block of a Markdown text, in order: its `##` section, its first line, its line
 * number and its code without the indentation of the list it stands in.
 */
export function shellBlocks(markdown) {
  const blocks = [];
  let section = "";
  let open = null;
  for (const [i, line] of markdown.split("\n").entries()) {
    if (open) {
      if (line.trim() === open.fence) {
        if (open.sh) blocks.push({ section, line: open.line, first: open.code.find((l) => l.trim())?.trim() ?? "", code: `${open.code.join("\n")}\n` });
        open = null;
      } else {
        open.code.push(line.startsWith(open.indent) ? line.slice(open.indent.length) : line.trimStart());
      }
      continue;
    }
    const fence = /^(\s*)(`{3,})(\S*)/.exec(line);
    if (fence) open = { indent: fence[1], fence: fence[2], sh: fence[3] === "sh", line: i + 1, code: [] };
    else if (line.startsWith("## ")) section = line.slice(3).trim();
  }
  if (open) throw new Error(`the block that starts on line ${open.line} is never closed`);
  return blocks;
}

/**
 * Pairs a guide's blocks with a plan. Each step names a block by its section and the start of its
 * first line, and says to run it or why it is skipped. Throws when a block of a covered section
 * has no step, or a step has no block: the guide changed and the test must follow.
 */
export function pair(blocks, steps) {
  const covered = new Set(steps.map((s) => s.section));
  const left = [...steps];
  const pairs = [];
  const problems = [];
  for (const block of blocks.filter((b) => covered.has(b.section))) {
    const at = left.findIndex((s) => s.section === block.section && block.first.startsWith(s.starts));
    if (at < 0) problems.push(`line ${block.line}, "${block.section}": no step for the block that starts with: ${block.first}`);
    else pairs.push({ block, step: left.splice(at, 1)[0] });
  }
  for (const s of left) problems.push(`"${s.section}": no block starts with: ${s.starts}`);
  if (problems.length) throw new Error(problems.join("\n"));
  return pairs;
}

/** The code with `tag` as the release it names: a guide names the next release shortly before that one is published. */
export function withRelease(code, tag) {
  const named = /^(\s*TAG=)v\d+\.\d+\.\d+[-.\w]*/m;
  if (!named.test(code)) throw new Error("the guide no longer names a release here: TAG=v…");
  return code.replace(named, (_, name) => name + tag);
}

/** The code with the guide's example values replaced. Each example must be there, or the guide changed. */
export function withValues(code, values = {}) {
  let out = code;
  for (const [example, value] of Object.entries(values)) {
    if (!out.includes(example)) throw new Error(`the block no longer has the example value: ${example}`);
    out = out.replaceAll(example, () => value);
  }
  return out;
}
