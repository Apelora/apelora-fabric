// SPDX-License-Identifier: AGPL-3.0-only
/** A path or address without the slashes at its end. No regular expression: `/\/+$/` takes seconds on a long run of slashes, and design files are untrusted. */
export function withoutEndSlashes(text: string): string {
  let end = text.length;
  while (end > 0 && text[end - 1] === "/") end--;
  return text.slice(0, end);
}
