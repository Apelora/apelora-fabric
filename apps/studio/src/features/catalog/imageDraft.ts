// SPDX-License-Identifier: AGPL-3.0-only
import { ApiRequestError } from "@apelora/api-client";
import {
  ARCHITECTURES, COMMAND_WORD, formatImageName, numericUser, parseImageName, portTypeOf, runtimeProblems,
  type ModuleClass, type OciImage, type Port, type Property, type Readiness, type Runtime, type Volume, withoutEndSlashes,
} from "@apelora/assembly-model";

import { client, messageOf } from "../deploy/api";

/** What an image said about itself when it was looked up. */
export interface ImageFacts { command: string[]; user?: string; ports: { number: number; type: Port["type"] }[]; volumes: string[] }
/** The one build of an image a module runs. */
export interface PinnedImage { image: OciImage; architectures: ModuleClass["architectures"]; facts?: ImageFacts }

export interface DraftVariable { key: string; name: string; value: string }
export interface DraftVolume { key: string; name: string; path: string; sizeGiB: string; class?: Volume["class"] }
export interface DraftSecret { file: string; variable: string }

/** What a module runs, as the designer edits it (ADR 0034). An empty `image` makes a drawing. */
export interface DraftImage {
  image: string;
  /** Set by a lookup; cleared when the name changes. */
  pinned: PinnedImage | null;
  /** Words separated by spaces; empty means the image's own command. */
  command: string;
  /** The start script of a copied catalog module, kept as it is. A command typed here replaces it. */
  script?: string;
  environment: DraftVariable[];
  /** By configuration field (its key in the draft): the file it arrives as and the variable with the file's path. */
  secrets: Record<string, DraftSecret>;
  volumes: DraftVolume[];
  /** The number of the image's user, or `user:group`; empty means root. */
  user: string;
  /** Whether it may run as several copies. Never with storage. */
  several: boolean;
  readiness?: Readiness;
}

let seq = 1;
export const newRowKey = () => `r${seq++}`;
export const emptyImage = (): DraftImage => ({ image: "", pinned: null, command: "", environment: [], secrets: {}, volumes: [], user: "", several: true });

/** The designer's view of a class's runtime, or `null` for one it cannot edit (a catalog image per version, a system container, a VM). */
export function imageDraftOf(cls: ModuleClass, propKey: (id: string) => string | undefined): DraftImage | null {
  const rt = cls.runtime;
  if (!rt) return emptyImage();
  if (!cls.custom || rt.kind !== "incus-oci-container" || !rt.image) return null;
  const owner = rt.volumes?.find((v) => v.owner)?.owner ?? Object.values(rt.secrets ?? {})[0];
  const [repository, digest] = rt.image.reference.split("@") as [string, string];
  return {
    image: formatImageName({ registry: rt.image.registry, repository, ...(rt.image.tag ? { tag: rt.image.tag } : { digest }) }),
    pinned: { image: rt.image, architectures: cls.architectures },
    command: (rt.command ?? []).join(" "),
    ...(rt.script ? { script: rt.script } : {}),
    environment: Object.entries(rt.environment ?? {}).map(([name, value]) => ({ key: newRowKey(), name, value })),
    secrets: Object.fromEntries(Object.entries(rt.secrets ?? {}).flatMap(([id, s]) => { const key = propKey(id); return key ? [[key, { file: s.file, variable: s.environment ?? "" }]] : []; })),
    volumes: (rt.volumes ?? []).map((v) => ({ key: newRowKey(), name: v.name, path: v.path, sizeGiB: String(v.sizeMiB / 1024), ...(v.class ? { class: v.class } : {}) })),
    user: owner ? (owner.uid === owner.gid ? String(owner.uid) : `${owner.uid}:${owner.gid}`) : "",
    several: rt.volumes?.length ? true : (rt.availability ?? "singleton") === "stateless",
    ...(rt.readiness ? { readiness: rt.readiness } : {}),
  };
}

/** The runtime a draft describes, or what is missing. `ids` maps a configuration field's key to its id. */
export function runtimeFromDraft(d: DraftImage, fields: readonly { key: string; prop: Property }[]): { ok: true; runtime: Runtime; architectures: ModuleClass["architectures"] } | { ok: false; errors: string[] } {
  const errors: string[] = [];
  if (!d.pinned) return { ok: false, errors: ["Image: choose Look up, so the module is pinned to one build of the image."] };
  const words = d.command.trim().split(/\s+/).filter(Boolean);
  const odd = words.find((w) => !COMMAND_WORD.test(w));
  if (odd) errors.push(`Command: “${odd.slice(0, 40)}” has a character a command cannot carry (quotes, $, & and others). Put it in the image, or in a variable.`);
  const environment: Record<string, string> = {};
  for (const v of d.environment) {
    const name = v.name.trim();
    if (!name && !v.value.trim()) continue;
    if (!/^[A-Z_][A-Z0-9_]{0,127}$/.test(name)) errors.push(`Variables: “${name.slice(0, 40)}” is not a name. Use capital letters, digits and underscores.`);
    else if (name in environment) errors.push(`Variables: ${name} is there twice.`);
    environment[name] = v.value;
  }
  const user = d.user.trim();
  const owner = user ? numericUser(user) : undefined;
  if (user && !owner) errors.push("User: enter the number of the image's user, such as 1000 or 1000:1000.");
  const volumes: Volume[] = d.volumes.map((v) => {
    const path = v.path.trim();
    const size = Math.round(Number(v.sizeGiB) * 1024);
    if (!/^\/[^\0\r\n]+$/.test(path) || /(?:^|\/)\.\.?(?:\/|$)/.test(path)) errors.push(`Storage: “${path}” is not a folder. Enter its full path in the image, such as /data.`);
    if (!Number.isFinite(size) || size < 64) errors.push(`Storage: ${path || "a folder"} needs a size of at least 0.0625 GiB.`);
    return { name: v.name, path, sizeMiB: size, ...(v.class ? { class: v.class } : {}), ...(owner && owner.uid + owner.gid > 0 ? { owner } : {}) };
  });
  if (new Set(volumes.map((v) => withoutEndSlashes(v.path))).size < volumes.length) errors.push("Storage: the same folder is there twice.");
  const secrets: NonNullable<Extract<Runtime, { kind: "incus-oci-container" }>["secrets"]> = {};
  for (const { key, prop } of fields) {
    if (prop.type !== "secret") continue;
    const s = d.secrets[key];
    const variable = s?.variable.trim() ?? "";
    if (variable && !/^[A-Z_][A-Z0-9_]{0,127}$/.test(variable)) errors.push(`${prop.label}: “${variable.slice(0, 40)}” is not a variable's name. Use capital letters, digits and underscores.`);
    secrets[prop.id] = { file: s?.file || prop.id, uid: owner?.uid ?? 0, gid: owner?.gid ?? 0, ...(variable ? { environment: variable } : {}) };
  }
  if (errors.length) return { ok: false, errors };
  return {
    ok: true,
    architectures: d.pinned.architectures,
    runtime: {
      kind: "incus-oci-container",
      image: d.pinned.image,
      availability: volumes.length ? "stateful" : d.several ? "stateless" : "singleton",
      ...(words.length ? { command: words } : d.script ? { script: d.script } : {}),
      ...(Object.keys(environment).length ? { environment } : {}),
      ...(Object.keys(secrets).length ? { secrets } : {}),
      ...(volumes.length ? { volumes } : {}),
      ...(d.readiness ? { readiness: d.readiness } : {}),
    },
  };
}

/** Problems between a class's runtime and its settings, in words for the designer. */
export const runtimeErrors = (cls: ModuleClass): string[] => runtimeProblems(cls).map((p) => `Image: ${p.replace(`${cls.id}: `, "")}`);

/** A volume name not used yet: `data`, then `data-2`. */
export function freeName(taken: readonly string[]): string {
  for (let i = 1; ; i++) { const n = i === 1 ? "data" : `data-${i}`; if (!taken.includes(n)) return n; }
}

/** The folders of an image that the draft has no storage for yet. */
export const missingVolumes = (d: DraftImage): string[] => {
  const have = new Set(d.volumes.map((v) => withoutEndSlashes(v.path.trim())));
  return (d.pinned?.facts?.volumes ?? []).filter((v) => !have.has(withoutEndSlashes(v)));
};

/** The start of a digest, enough to compare by eye. */
export const shortDigest = (reference: string): string => reference.slice(reference.indexOf("@") + 1).slice(0, "sha256:".length + 12);

const KNOWN: ReadonlySet<string> = new Set(ARCHITECTURES);

/** Asks the control plane which build a name has now. `offline`: nobody was asked, for want of a control plane or a sign-in. A name that is pinned already works without a registry that answers. */
export async function lookUpImage(text: string): Promise<{ ok: true; pinned: PinnedImage } | { ok: false; error: string; offline?: true }> {
  const name = parseImageName(text);
  if (!name.ok) return name;
  const { registry, repository, tag, digest } = name.image;
  const version = tag && tag.length <= 40 ? { version: tag } : {};
  // A name with a digest asks for that build, whatever its tag has now.
  const under = digest ? {} : { tag: tag ?? "latest" };
  try {
    const r = await client.request("lookup_image", { query: { server: registry, alias: digest ? `${repository}@${digest}` : `${repository}:${tag ?? "latest"}` } });
    const architectures = r.architectures.filter((a): a is ModuleClass["architectures"][number] => KNOWN.has(a));
    if (architectures.length === 0) return { ok: false, error: "This image is not built for x86-64 or ARM64 Linux, so no server can run it." };
    const ports = r.ports.flatMap((p) => { const type = portTypeOf(p.number, p.transport); return type ? [{ number: p.number, type }] : []; });
    return { ok: true, pinned: { image: { registry, reference: r.alias, ...version, ...under }, architectures, facts: { command: r.command, ...(r.user ? { user: r.user } : {}), ports, volumes: r.volumes } } };
  } catch (e) {
    // An answer of the control plane itself, not a failed connection or a proxy's page.
    const refused = e instanceof ApiRequestError && e.status > 0 && e.code !== "http_error";
    // Nobody answers for this image, but the digest already says which build it is.
    if (digest && (!refused || ["registry_not_listed", "registry_unreachable"].includes(e.code))) {
      return { ok: true, pinned: { image: { registry, reference: `${repository}@${digest}`, ...version }, architectures: [...ARCHITECTURES] } };
    }
    if (!refused) return { ok: false, offline: true, error: "The Studio cannot reach the control plane, which looks images up. Connect it first, or enter the image with its digest (name@sha256:…)." };
    if (e.unauthenticated) return { ok: false, offline: true, error: "Sign in first: the control plane looks images up for people who are signed in." };
    return { ok: false, error: messageOf(e) };
  }
}
