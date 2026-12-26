// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react";
import { formatImageName, type ModuleClass, type OciImage } from "@apelora/assembly-model";

import { lookUpImage, type PinnedImage } from "./imageDraft";

/** What the registry has now under the tag a module's image was looked up by (ADR 0034). */
export type NewestBuild = { kind: "asking" } | { kind: "newest" } | { kind: "newer"; pinned: PinnedImage } | { kind: "unknown"; why: string } | { kind: "offline" };

/** An image as people write it: with its tag, else the version it is known by, else its digest. */
export function imageName(i: OciImage): string {
  const [repository, digest] = i.reference.split("@") as [string, string];
  const tag = i.tag ?? i.version;
  return formatImageName({ registry: i.registry, repository, ...(tag ? { tag } : { digest }) });
}

/** The image that was looked up by a tag, which can have a newer build. A catalog image, also in a copy of its module, has none and follows Apelora's releases. */
export function followed(cls: ModuleClass | undefined): OciImage | undefined {
  const rt = cls?.runtime;
  return rt?.kind === "incus-oci-container" && rt.image?.tag ? rt.image : undefined;
}

type Answer = Awaited<ReturnType<typeof lookUpImage>>;
/** A registry is asked again after this long. A failure is not kept: opening the window again asks again. */
const FRESH_MS = 10 * 60_000;
const known = new Map<string, { at: number; answer: Promise<Answer> }>();
// One after another: the control plane takes two lookups of a person at a time, and the designer needs one.
let last: Promise<unknown> = Promise.resolve();

function ask(name: string): Promise<Answer> {
  const had = known.get(name);
  if (had && Date.now() - had.at < FRESH_MS) return had.answer;
  const answer = last.then(() => lookUpImage(name));
  last = answer;
  known.set(name, { at: Date.now(), answer });
  void answer.then((r) => { if (!r.ok) known.delete(name); });
  return answer;
}

/** Whether the registry has a newer build of `image` under its tag. Asks when it is first shown. */
export function useNewestBuild(image: OciImage | undefined): NewestBuild | undefined {
  const name = image && imageName(image);
  const [got, setGot] = useState<{ name: string; answer: Answer } | null>(null);
  useEffect(() => {
    if (!name) return;
    let current = true;
    void ask(name).then((answer) => { if (current) setGot({ name, answer }); });
    return () => { current = false; };
  }, [name]);
  if (!image) return undefined;
  if (got?.name !== name) return { kind: "asking" };
  const r = got!.answer;
  if (!r.ok) return r.offline ? { kind: "offline" } : { kind: "unknown", why: r.error };
  return r.pinned.image.reference === image.reference ? { kind: "newest" } : { kind: "newer", pinned: r.pinned };
}
