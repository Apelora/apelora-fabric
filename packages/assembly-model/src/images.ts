import { DEFAULT_PORTS } from "./network";
import type { PortType } from "./schema";
import { withoutEndSlashes } from "./text";

/** The name of a container image as people write it, taken apart. */
export interface ImageName {
  /** `https://ghcr.io` */
  registry: string;
  /** `acme/shop`, with Docker Hub's `library/` spelled out. */
  repository: string;
  /** `latest` when neither a tag nor a digest was written. */
  tag?: string;
  /** `sha256:…` when the name is pinned already. */
  digest?: string;
}

const HOST = /^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?(?::\d{1,5})?$/;
const REPOSITORY = /^[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*(?:\/[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*)*$/;
const TAG = /^[A-Za-z0-9_][A-Za-z0-9._-]{0,127}$/;
const DIGEST = /^sha256:[0-9a-f]{64}$/;

/** Reads an image name as `docker pull` takes it: `nginx`, `ghcr.io/acme/shop:1.4`, `acme/shop@sha256:…`. */
export function parseImageName(text: string): { ok: true; image: ImageName } | { ok: false; error: string } {
  const no = (error: string) => ({ ok: false as const, error });
  const name = text.trim().replace(/^(?:docker|oci|https):\/\//, "").replace(/^docker pull\s+/, "");
  if (!name) return no("Enter the name of an image, such as ghcr.io/acme/shop:1.4.");
  if (name.length > 300) return no("An image name has at most 300 characters.");
  const at = name.indexOf("@");
  const digest = at < 0 ? undefined : name.slice(at + 1);
  if (digest !== undefined && !DIGEST.test(digest)) return no("The part after @ must be sha256: and 64 hex digits.");
  let rest = at < 0 ? name : name.slice(0, at);
  const slash = rest.indexOf("/");
  const first = slash < 0 ? "" : rest.slice(0, slash);
  let host = "docker.io";
  if (first && (first.includes(".") || first.includes(":") || first === "localhost")) { host = first; rest = rest.slice(slash + 1); }
  if (host === "index.docker.io" || host === "registry-1.docker.io") host = "docker.io";
  const colon = rest.lastIndexOf(":");
  const tag = colon > rest.lastIndexOf("/") ? rest.slice(colon + 1) : undefined;
  if (colon > rest.lastIndexOf("/")) rest = rest.slice(0, colon);
  if (tag !== undefined && !TAG.test(tag)) return no("The part after : must be a tag, such as 1.4 or latest.");
  if (!HOST.test(host)) return no(`${host} is not the address of a registry.`);
  if (!REPOSITORY.test(rest)) return no(rest !== rest.toLowerCase() ? "Image names have lowercase letters only." : "This is not an image name. Write it like ghcr.io/acme/shop:1.4.");
  const repository = host === "docker.io" && !rest.includes("/") ? `library/${rest}` : rest;
  return { ok: true, image: { registry: `https://${host}`, repository, ...(tag ? { tag } : digest ? {} : { tag: "latest" }), ...(digest ? { digest } : {}) } };
}

/** An image name the way people write it: no `https://`, no `docker.io/library/`. */
export function formatImageName(i: ImageName): string {
  const host = withoutEndSlashes(i.registry.replace(/^https:\/\//, ""));
  const repository = host === "docker.io" ? i.repository.replace(/^library\//, "") : `${host}/${i.repository}`;
  return `${repository}${i.tag ? `:${i.tag}` : i.digest ? `@${i.digest}` : ""}`;
}

/** Numbers that web programs in images commonly listen on, besides 80. */
const WEB = new Set([3000, 5000, 8000, 8080]);

/** The protocol a port number usually carries, or `undefined` for a UDP port no protocol here uses. */
export function portTypeOf(number: number, transport: string): PortType | undefined {
  const usual = Object.entries(DEFAULT_PORTS).find(([type, d]) => type !== "metrics" && d.port === number && d.transport === transport);
  if (usual) return usual[0] as PortType;
  if (transport !== "tcp") return undefined;
  return WEB.has(number) ? "http" : "tcp";
}

/** A numeric user of an image (`1000`, `1000:1000`), which owns its volumes and secret files. The group is the user's number unless given. */
export function numericUser(user: string | null | undefined): { uid: number; gid: number } | undefined {
  const m = /^(\d{1,5})(?::(\d{1,5}))?$/.exec(user?.trim() ?? "");
  if (!m) return undefined;
  const uid = Number(m[1]);
  const gid = m[2] === undefined ? uid : Number(m[2]);
  return uid <= 65535 && gid <= 65535 ? { uid, gid } : undefined;
}
