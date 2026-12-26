// SPDX-License-Identifier: AGPL-3.0-only
import { describe, expect, it } from "vitest";

import { adoptClass, currentClasses, isDesignCopy, reconcileClasses } from "./classes";
import { addModule, connect, createEmptyAssembly, setConfig, updatePort } from "./ops";
import type { ApplicationAssembly, ModuleClass, Port } from "./schema";

const port = (id: string, o: Partial<Port> = {}): Port => ({ id, name: id, direction: "input", type: "http", optional: true, multiplicity: "many", ...o });
const image = (digit: string) => ({ kind: "incus-oci-container" as const, image: { registry: "https://ghcr.io", reference: `acme/shop@sha256:${digit.repeat(64)}` } });
const cls = (over: Partial<ModuleClass> = {}): ModuleClass => ({
  id: "custom-shop", version: "1.0.0", displayName: "Shop", category: "Custom", summary: "", iconAssetPath: "generic-box", runtimeImage: { ref: null },
  architectures: ["x86_64"], ports: [port("web")], resources: { cpu: 1, memoryMiB: 128 }, custom: true, ...over,
});
const lookupIn = (list: ModuleClass[]) => (name: string, version: string) => list.find((c) => c.id === name && c.version === version);
const design = (c: ModuleClass): ApplicationAssembly => ({ ...addModule(createEmptyAssembly("shop"), c, { x: 0, y: 0 }).assembly, catalog: { classes: [c] } });

describe("reconcileClasses", () => {
  it("adds a class the browser does not know, and leaves the design alone", () => {
    const a = design(cls());
    const r = reconcileClasses(a, () => undefined);
    expect(r.assembly).toBe(a);
    expect(r.add.map((c) => c.version)).toEqual(["1.0.0"]);
  });

  it("keeps the design's own class when the browser has another under the same name and version", () => {
    const mine = cls({ runtime: image("b") });
    const r = reconcileClasses(design(cls({ runtime: image("a") })), lookupIn([mine]));
    const version = r.assembly.spec.modules[0]!.classRef.version;
    expect(version).toMatch(/^1\.0\.0-c[0-9a-f]{8}$/);
    expect(r.add).toHaveLength(1);
    expect(r.add[0]).toMatchObject({ version, runtime: image("a") });
    expect(isDesignCopy(r.add[0]!)).toBe(true);
    expect(r.assembly.catalog?.classes.map((c) => c.version)).toEqual([version]);
    // Opened again, or in another browser, it is the same version and nothing is added.
    const again = reconcileClasses(r.assembly, lookupIn([mine, r.add[0]!]));
    expect(again.assembly).toBe(r.assembly);
    expect(again.add).toEqual([]);
    expect(reconcileClasses(design(cls({ runtime: image("a") })), lookupIn([mine])).assembly.spec.modules[0]!.classRef.version).toBe(version);
  });

  it("sees no difference in the order of keys or in where the class is kept", () => {
    const { custom: _custom, displayName, ...rest } = cls({ runtime: image("a") });
    const a = design({ ...rest, displayName });
    expect(reconcileClasses(a, lookupIn([cls({ runtime: image("a") })]))).toEqual({ assembly: a, add: [] });
  });

  it("never replaces a built-in class or makes a copy of it", () => {
    const { custom: _custom, ...builtin } = cls({ id: "nginx", runtime: image("a") });
    const a = design(cls({ id: "nginx", runtime: image("b") }));
    expect(reconcileClasses(a, lookupIn([builtin]))).toEqual({ assembly: a, add: [] });
  });

  it("moves a component together with a class it is made of", () => {
    const inner = cls({ runtime: image("a") });
    const component = (c: ModuleClass) => cls({ id: "custom-pair", composition: { modules: addModule(createEmptyAssembly("x"), c, { x: 0, y: 0 }).assembly.spec.modules, connections: [], layout: [], exposes: [] } });
    const a = { ...design(component(inner)), catalog: { classes: [component(inner), inner] } };
    const r = reconcileClasses(a, lookupIn([component(inner), cls({ runtime: image("b") })]));
    const pair = r.add.find((c) => c.id === "custom-pair")!;
    const shop = r.add.find((c) => c.id === "custom-shop")!;
    expect(isDesignCopy(pair) && isDesignCopy(shop)).toBe(true);
    expect(pair.composition!.modules[0]!.classRef.version).toBe(shop.version);
    expect(r.assembly.spec.modules[0]!.classRef.version).toBe(pair.version);
  });

  it("ends when components name each other", () => {
    const loop = (id: string, other: string) => cls({ id, composition: { modules: [{ ...addModule(createEmptyAssembly("x"), cls({ id: other }), { x: 0, y: 0 }).assembly.spec.modules[0]! }], connections: [], layout: [], exposes: [] } });
    const a = { ...design(loop("custom-a", "custom-b")), catalog: { classes: [loop("custom-a", "custom-b"), loop("custom-b", "custom-a")] } };
    expect(reconcileClasses(a, () => undefined).add).toHaveLength(2);
  });

  it("never brings a second definition beside the one the catalog lists, whatever version it claims", () => {
    const mine = cls({ runtime: image("a") });
    const r = reconcileClasses(design(cls({ version: "2.0.0", runtime: image("b") })), lookupIn([mine]), () => mine);
    expect(r.add[0]!.version).toMatch(/^2\.0\.0-c/);
    expect(currentClasses([mine, ...r.add])).toEqual([mine]);
    expect(currentClasses([...r.add, mine])).toEqual([mine]);
  });

  it("runs what each module names when a file claims the version its copy would get", () => {
    const mine = cls({ runtime: image("c") });
    const a = cls({ runtime: image("a") });
    const claimed = reconcileClasses(design(a), lookupIn([mine])).add[0]!.version;
    const b = cls({ version: claimed, runtime: image("b") });
    const file = { ...design(a), catalog: { classes: [a, b] } };
    const r = reconcileClasses(file, lookupIn([mine]));
    const used = r.assembly.spec.modules[0]!.classRef.version;
    expect(used).toBe(`${claimed}.2`);
    expect(r.add.find((c) => c.version === used)?.runtime).toEqual(image("a"));
  });

  it("lists one definition per class: the browser's own", () => {
    const copy = cls({ version: "1.0.0-c0123abcd" });
    expect(currentClasses([copy, cls()]).map((c) => c.version)).toEqual(["1.0.0"]);
    expect(currentClasses([cls(), copy]).map((c) => c.version)).toEqual(["1.0.0"]);
    expect(currentClasses([copy])).toEqual([copy]);
  });
});

describe("adoptClass", () => {
  const was = cls({ ports: [port("web"), port("admin"), port("db", { direction: "output", type: "postgres" })], properties: [{ id: "size", label: "Size", type: "string", required: false }, { id: "old", label: "Old", type: "string", required: false }] });
  const now = cls({ version: "2.0.0", resources: { cpu: 2, memoryMiB: 256 }, ports: [port("web", { number: 8080 }), port("db", { direction: "output", type: "postgres" }), port("stats", { type: "metrics", direction: "output" })], properties: [was.properties![0]!] });

  it("follows the class, keeps what was changed on the module, and drops cables to ports that are gone", () => {
    const peer = cls({ id: "custom-peer", ports: [port("out", { direction: "output" })] });
    let a = addModule(createEmptyAssembly("shop"), was, { x: 0, y: 0 }).assembly;
    a = addModule(a, peer, { x: 300, y: 0 }).assembly;
    const [shop, other] = a.spec.modules.map((m) => m.id) as [string, string];
    for (const p of ["web", "admin"]) { const c = connect(a, { moduleId: other, portId: "out" }, { moduleId: shop, portId: p }); if ("error" in c) throw new Error(c.error.message); a = c.assembly; }
    a = updatePort(a, shop, "db", { type: "mysql" });
    a = setConfig(setConfig(a, shop, "size", "big"), shop, "old", "x");
    const m = adoptClass(a, was, now).spec.modules[0]!;
    expect(m.classRef.version).toBe("2.0.0");
    expect(m.ports.map((p) => [p.id, p.type, p.number])).toEqual([["web", "http", 8080], ["db", "mysql", undefined], ["stats", "metrics", undefined]]);
    expect(m.resources).toEqual({ cpu: 2, memoryMiB: 256 });
    expect(m.config).toEqual({ size: "big" });
    expect(adoptClass(a, was, now).spec.connections.map((c) => c.target.portId)).toEqual(["web"]);
    expect(adoptClass(a, was, now).spec.modules[1]).toBe(a.spec.modules[1]);
  });

  it("changes only the modules it is told to", () => {
    let a = addModule(createEmptyAssembly("shop"), was, { x: 0, y: 0 }).assembly;
    a = addModule(a, was, { x: 300, y: 0 }).assembly;
    expect(adoptClass(a, was, now, [a.spec.modules[1]!.id]).spec.modules.map((m) => m.classRef.version)).toEqual(["1.0.0", "2.0.0"]);
    expect(adoptClass(a, cls({ id: "custom-else" }), now)).toBe(a);
  });
});
