// SPDX-License-Identifier: AGPL-3.0-only
import { addModule, createEmptyAssembly, instanceRequestFor, isDesignCopy, type ApplicationAssembly, type ModuleClass } from "@apelora/assembly-model";
import { MODULE_CLASSES, allClasses, lookupClass, setCustomClasses } from "@apelora/module-catalog";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { classFromDraft, draftFromClass, draftFromPorts, emptyDraft, emptyProp, useCustomCatalog, withBuild, type Draft } from "./customCatalog";
import { lookUpImage, missingVolumes, type PinnedImage } from "./imageDraft";
import { followed, imageName } from "./newerBuild";
import { client } from "../deploy/api";
import { addSnapshot, peekSnapshot, readSnapshot } from "../snapshots/snapshots";
import { ApiRequestError } from "@apelora/api-client";

const digest = (d: string) => `sha256:${d.repeat(64)}`;
const pinned = (d = "a"): PinnedImage => ({ image: { registry: "https://ghcr.io", reference: `acme/shop@${digest(d)}`, version: "1.4", tag: "1.4" }, architectures: ["x86_64"] });
const built = (d: Draft): ModuleClass => { const r = classFromDraft(d); if (!r.ok) throw new Error(r.errors.join("; ")); return r.cls; };
const refused = (d: Draft) => { const r = classFromDraft(d); return r.ok ? [] : r.errors; };
const builtin = (id: string) => MODULE_CLASSES.find((c) => c.id === id)!;

const shop = (): Draft => {
  const secret = { ...emptyProp(), label: "Admin password", type: "secret" as const };
  const workers = { ...emptyProp(), label: "Workers", type: "int" as const, default: "4" };
  const d = emptyDraft();
  return {
    ...d, name: "Shop", properties: [secret, workers],
    ports: d.ports.map((p) => (p.name === "in" ? { ...p, name: "web", type: "http" as const, number: "8080" } : p)),
    image: {
      ...d.image, image: "ghcr.io/acme/shop:1.4", pinned: pinned(), command: "shop serve --workers={workers}", user: "1000:50",
      environment: [{ key: "e1", name: "LOG_LEVEL", value: "info" }], secrets: { [secret.key]: { file: "", variable: "ADMIN_PASSWORD_FILE" } },
      volumes: [{ key: "v1", name: "data", path: "/data", sizeGiB: "2" }],
    },
  };
};

beforeEach(() => { useCustomCatalog.setState({ classes: [] }); setCustomClasses([]); });
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe("a module that runs an image of one's own", () => {
  it("becomes a class a deployment can run", () => {
    const cls = built(shop());
    expect(cls.ports.find((p) => p.id === "web")?.number).toBe(8080);
    expect(cls.architectures).toEqual(["x86_64"]);
    const r = instanceRequestFor(cls, {}, { project: "p", name: "shop" });
    expect(r.ok && r.request).toMatchObject({
      source: { protocol: "oci", server: "https://ghcr.io", alias: `acme/shop@${digest("a")}` },
      config: { "oci.entrypoint": "shop serve --workers=4", "environment.LOG_LEVEL": "info", "environment.ADMIN_PASSWORD_FILE": "/etc/apelora/secrets/admin-password" },
      volumes: [{ name: "data", sizeMib: 2048, path: "/data", owner: { uid: 1000, gid: 50 } }],
      secrets: [{ secret: "admin-password", file: "admin-password", uid: 1000, gid: 50 }],
    });
  });

  it("is the same class after it was opened and saved again", () => {
    const cls = built(shop());
    useCustomCatalog.getState().save(cls);
    expect(built(draftFromClass(cls, true))).toEqual(cls);
  });

  it("may run as several copies only without storage", () => {
    const d = shop();
    const plain = { ...d, image: { ...d.image, volumes: [] } };
    expect(built(d).runtime?.availability).toBe("stateful");
    expect(built(plain).runtime?.availability).toBe("stateless");
    expect(built({ ...plain, image: { ...plain.image, several: false } }).runtime?.availability).toBe("singleton");
  });

  it("is only a drawing without an image", () => {
    expect(built({ ...emptyDraft(), name: "Box" }).runtime).toBeUndefined();
  });

  it("says what is wrong, in the words of the form", () => {
    const d = shop();
    const wrong = (image: Partial<Draft["image"]>) => refused({ ...d, image: { ...d.image, ...image } }).join(" ");
    expect(wrong({ pinned: null })).toMatch(/choose Look up/);
    expect(wrong({ command: 'sh -c "echo $HOME"' })).toMatch(/^Command: /);
    expect(wrong({ command: "shop --size={size}" })).toMatch(/\{size\}, which is not a setting/);
    expect(wrong({ environment: [{ key: "x", name: "log-level", value: "x" }] })).toMatch(/capital letters/);
    expect(wrong({ environment: [{ key: "x", name: "APELORA_X", value: "x" }] })).toMatch(/reserved/);
    expect(wrong({ user: "app" })).toMatch(/number of the image's user/);
    expect(wrong({ volumes: [{ key: "v", name: "data", path: "data", sizeGiB: "1" }] })).toMatch(/not a folder/);
    expect(wrong({ volumes: [{ key: "v", name: "data", path: "/data", sizeGiB: "x" }] })).toMatch(/size/);
    expect(wrong({ volumes: [{ key: "v", name: "data", path: "/data", sizeGiB: "1" }, { key: "w", name: "data-2", path: "/data/", sizeGiB: "1" }] })).toMatch(/twice/);
    expect(refused({ ...d, ports: d.ports.map((p) => (p.name === "web" ? { ...p, number: "99999" } : p)) }).join(" ")).toMatch(/between 1 and 65535/);
  });
});

describe("a copy of a catalog module", () => {
  it("runs what the original runs, with its version and metrics", () => {
    const nginx = builtin("nginx");
    const copy = built(draftFromClass(nginx, false));
    expect(copy).toMatchObject({ runtime: nginx.runtime, metrics: nginx.metrics, architectures: nginx.architectures, custom: true });
    expect(copy.properties).toEqual(nginx.properties);
    // Opened again, it still does.
    expect(built(draftFromClass(copy, true)).runtime).toEqual(nginx.runtime);
  });

  it("keeps its ports' ids when they are renamed, so cables and what it runs still find them", () => {
    const d = draftFromClass(builtin("nginx"), false);
    const copy = built({ ...d, ports: [...d.ports.map((p) => (p.id === "upstream" ? { ...p, name: "shop" } : p)), { ...d.ports[0]!, key: "new", id: undefined, name: "upstream", direction: "input" as const }] });
    expect(copy.ports.map((p) => [p.id, p.name])).toEqual([["http", "in"], ["upstream", "shop"], ["net", "net"], ["upstream-2", "upstream"]]);
  });

  it("installs the packages its field lists, and none without the field", () => {
    const draft = draftFromClass(builtin("debian"), false);
    expect(built(draft).runtime).toMatchObject({ packages: "packages" });
    const without = built({ ...draft, properties: draft.properties.filter((p) => p.id !== "packages") });
    expect(without.runtime).toMatchObject({ packages: undefined });
    expect(without.runtime?.imageBy).toBeDefined();
  });

  it("takes the volumes of the module it was saved from", () => {
    const db = builtin("postgresql");
    const volumes = [{ name: "data", sizeMiB: 2048, path: "/var/lib/postgresql/data" }];
    expect(built(draftFromPorts("orders", db.ports, db.resources, "generic-box", db, undefined, volumes)).runtime?.volumes).toEqual(volumes);
  });
});

describe("opening a design", () => {
  const design = (cls: ModuleClass) => ({ spec: { modules: [{ id: "shop-1", name: "shop-1", classRef: { name: cls.id, version: cls.version }, resources: cls.resources, ports: cls.ports }], connections: [] }, catalog: { classes: [cls] } }) as unknown as ApplicationAssembly;

  it("runs the image the design was saved with, not the one this browser has now", () => {
    const theirs = built(shop());
    const mine = built({ ...shop(), image: { ...shop().image, pinned: pinned("b") } });
    useCustomCatalog.getState().save(mine);
    const { assembly, added } = useCustomCatalog.getState().bind(design(theirs));
    expect(added).toBe(1);
    const ref = assembly.spec.modules[0]!.classRef;
    const used = lookupClass(ref.name, ref.version)!;
    expect(isDesignCopy(used)).toBe(true);
    expect(used.runtime).toEqual(theirs.runtime);
    expect(lookupClass(mine.id, mine.version)?.runtime).toEqual(mine.runtime);
    expect(useCustomCatalog.getState().bind(design(mine)).added).toBe(0);
  });

  const withImage = (d: string) => built({ ...shop(), image: { ...shop().image, pinned: pinned(d) } });
  const listed = () => allClasses().filter((c) => c.custom).map((c) => c.runtime);

  it("leaves the catalog's own module alone when the design's copy of it is edited", () => {
    const [mine, theirs] = [withImage("b"), withImage("a")];
    useCustomCatalog.getState().save(mine);
    const { assembly } = useCustomCatalog.getState().bind(design(theirs));
    const { name, version } = assembly.spec.modules[0]!.classRef;
    const edited = built({ ...draftFromClass(lookupClass(name, version)!, true), summary: "changed here" });
    useCustomCatalog.getState().save(edited);
    expect(isDesignCopy(edited)).toBe(true);
    expect(edited.version).not.toBe(version);
    expect(lookupClass(mine.id, mine.version)?.runtime).toEqual(mine.runtime);
    expect(listed()).toEqual([mine.runtime]);
  });

  it("lists the browser's own module after a design brought another version of it and the own one was saved again", () => {
    const [mine, theirs] = [withImage("b"), withImage("a")];
    useCustomCatalog.getState().save(mine);
    useCustomCatalog.getState().bind(design({ ...theirs, version: "2.0.0" }));
    useCustomCatalog.getState().save(built(draftFromClass(mine, true)));
    expect(listed()).toEqual([mine.runtime]);
  });

  it("does not list a module that takes the name of a built-in one", () => {
    useCustomCatalog.getState().bind(design({ ...withImage("a"), id: "nginx", version: "9.0.0" }));
    expect(allClasses().filter((c) => c.id === "nginx")).toEqual([builtin("nginx")]);
  });

  it("restores a snapshot with the image it was saved with", () => {
    const kept = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v) });
    const before = withImage("a");
    useCustomCatalog.getState().save(before);
    const saved = addSnapshot("before", addModule(createEmptyAssembly("shop"), before, { x: 0, y: 0 }).assembly);
    if (!saved.ok) throw new Error(saved.error);
    useCustomCatalog.getState().save({ ...withImage("b"), id: before.id });
    const count = useCustomCatalog.getState().classes.length;
    expect(peekSnapshot(saved.list[0]!)).not.toBeNull();
    expect(useCustomCatalog.getState().classes).toHaveLength(count);
    const { name, version } = readSnapshot(saved.list[0]!)!.spec.modules[0]!.classRef;
    expect(lookupClass(name, version)?.runtime).toEqual(before.runtime);
  });
});

describe("a newer build of the image", () => {
  it("changes the build and nothing else, and keeps the version of a class of one's own", () => {
    const was = built(shop());
    const now = withBuild(was, pinned("b"));
    expect(now).toEqual({ ...was, architectures: ["x86_64"], runtime: { ...was.runtime, image: pinned("b").image } });
  });

  it("gives a design's own copy a name of its own and leaves the catalog's alone", () => {
    const mine = built(shop());
    useCustomCatalog.getState().save(mine);
    const copy = { ...mine, version: "1.0.0-c0000000a" };
    const now = withBuild(copy, pinned("b"));
    expect(isDesignCopy(now)).toBe(true);
    expect(now.version).not.toBe(copy.version);
    expect(lookupClass(mine.id, mine.version)?.runtime).toEqual(mine.runtime);
  });

  it("is looked for under a tag, and only for an image of one's own", () => {
    const mine = { ...built(shop()), custom: true };
    expect(imageName(followed(mine)!)).toBe("ghcr.io/acme/shop:1.4");
    const { tag: _tag, ...byDigest } = pinned().image;
    expect(followed(withBuild(mine, { ...pinned(), image: byDigest }))).toBeUndefined();
    for (const c of MODULE_CLASSES) expect(followed(c), c.id).toBeUndefined();
    // The number a catalog image shows is not always its tag (3.16.0 and v3.16.0): a copy of the module has none to follow.
    const copy = built({ ...draftFromClass(builtin("prometheus"), false), name: "My Prometheus" });
    expect(copy.runtime).toMatchObject({ image: { version: expect.any(String) } });
    expect(followed({ ...copy, custom: true })).toBeUndefined();
    expect(followed(undefined)).toBeUndefined();
  });
});

describe("lookUpImage", () => {
  const answer = { server: "https://ghcr.io", alias: `acme/shop@${digest("a")}`, tag: "1.4", architectures: ["aarch64", "x86_64"], user: "1000", command: ["shop"], environment: [], ports: [{ number: 8080, transport: "tcp" }, { number: 9999, transport: "udp" }], volumes: ["/data", "/cache"] };
  const refuse = (status: number, code: string) => vi.spyOn(client, "request").mockRejectedValue(new ApiRequestError(status, code, `the reason for ${code}`));

  it("asks for the name as it was meant and keeps the tag only to show it", async () => {
    const request = vi.spyOn(client, "request").mockResolvedValue(answer as never);
    const r = await lookUpImage("ghcr.io/acme/shop:1.4");
    expect(request).toHaveBeenCalledWith("lookup_image", { query: { server: "https://ghcr.io", alias: "acme/shop:1.4" } });
    expect(r).toEqual({ ok: true, pinned: { image: { registry: "https://ghcr.io", reference: answer.alias, version: "1.4", tag: "1.4" }, architectures: ["aarch64", "x86_64"], facts: { command: ["shop"], user: "1000", ports: [{ number: 8080, type: "http" }], volumes: ["/data", "/cache"] } } });
    const d = shop().image;
    expect(r.ok && missingVolumes({ ...d, pinned: r.pinned })).toEqual(["/cache"]);
  });

  it("takes a name that is pinned already when nobody answers for its registry", async () => {
    const name = `registry.example/shop@${digest("c")}`;
    for (const [status, code] of [[400, "registry_not_listed"], [502, "registry_unreachable"], [0, "network_error"], [502, "http_error"]] as const) {
      refuse(status, code);
      expect(await lookUpImage(name), code).toEqual({ ok: true, pinned: { image: { registry: "https://registry.example", reference: `shop@${digest("c")}` }, architectures: ["x86_64", "aarch64"] } });
      expect((await lookUpImage("registry.example/shop:1")).ok, code).toBe(false);
    }
    refuse(404, "image_not_found");
    expect(await lookUpImage(name)).toEqual({ ok: false, error: "the reason for image_not_found" });
  });

  it("says what to do without a control plane or a sign-in", async () => {
    refuse(0, "network_error");
    expect(await lookUpImage("nginx")).toMatchObject({ offline: true, error: expect.stringMatching(/cannot reach the control plane/) });
    refuse(401, "unauthorized");
    expect(await lookUpImage("nginx")).toMatchObject({ offline: true, error: expect.stringMatching(/^Sign in first/) });
    expect(await lookUpImage("Not An Image")).toMatchObject({ ok: false });
  });
});
