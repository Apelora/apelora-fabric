// SPDX-License-Identifier: AGPL-3.0-only
import { describe, expect, it } from "vitest";

import { formatImageName, numericUser, parseImageName, portTypeOf } from "./images";
import { compileNetwork } from "./network";
import { addModule, connect, createEmptyAssembly, updatePort } from "./ops";
import { instanceRequestFor } from "./runtime";
import type { ModuleClass } from "./schema";

const digest = `sha256:${"a".repeat(64)}`;
const read = (text: string) => { const r = parseImageName(text); return r.ok ? r.image : r.error; };

describe("parseImageName", () => {
  it("reads names the way people write them", () => {
    expect(read("nginx")).toEqual({ registry: "https://docker.io", repository: "library/nginx", tag: "latest" });
    expect(read(" docker pull acme/shop:1.4 ")).toEqual({ registry: "https://docker.io", repository: "acme/shop", tag: "1.4" });
    expect(read("ghcr.io/acme/team/shop:1.4")).toEqual({ registry: "https://ghcr.io", repository: "acme/team/shop", tag: "1.4" });
    expect(read("registry.example:5000/shop")).toEqual({ registry: "https://registry.example:5000", repository: "shop", tag: "latest" });
    expect(read(`quay.io/acme/shop:1.4@${digest}`)).toEqual({ registry: "https://quay.io", repository: "acme/shop", tag: "1.4", digest });
    expect(read(`docker.io/nginx@${digest}`)).toEqual({ registry: "https://docker.io", repository: "library/nginx", digest });
  });

  it("says what is wrong with one", () => {
    expect(read("")).toMatch(/Enter the name/);
    expect(read("ghcr.io/Acme/Shop")).toMatch(/lowercase/);
    expect(read("acme/shop@sha256:abc")).toMatch(/64 hex/);
    expect(read("acme/shop:a b")).toMatch(/tag/);
    for (const bad of ["../etc", "acme//shop", "ghcr.io/", "acme/shop?x=1", "user:pw@ghcr.io/x"]) expect(parseImageName(bad).ok, bad).toBe(false);
  });

  it("writes a name back short, and the same name again", () => {
    for (const name of ["nginx:1.30", "acme/shop:1.4", "ghcr.io/acme/shop:latest", `acme/shop@${digest}`]) expect(formatImageName(read(name) as Exclude<ReturnType<typeof read>, string>)).toBe(name);
  });

  it("writes a long run of slashes from a design file without searching it again and again", () => {
    const started = performance.now();
    formatImageName({ registry: `https://a${"/".repeat(200_000)}b`, repository: "shop", tag: "1" });
    expect(performance.now() - started).toBeLessThan(1_000);
    expect(formatImageName({ registry: "https://ghcr.io//", repository: "acme/shop", tag: "1" })).toBe("ghcr.io/acme/shop:1");
  });
});

describe("what an image says", () => {
  it("names a protocol for its ports, and an owner only for a numeric user", () => {
    expect([80, 8080, 5432, 9115].map((n) => portTypeOf(n, "tcp"))).toEqual(["http", "http", "postgres", "tcp"]);
    expect([53, 9999].map((n) => portTypeOf(n, "udp"))).toEqual(["dns", undefined]);
    expect(numericUser("1000")).toEqual({ uid: 1000, gid: 1000 });
    expect(numericUser("1000:50")).toEqual({ uid: 1000, gid: 50 });
    for (const u of ["app", "70000", "", null, undefined]) expect(numericUser(u)).toBeUndefined();
  });
});

const cls = (id: string, over: Partial<ModuleClass>): ModuleClass => ({
  id, version: "1.0.0", displayName: id, category: "Custom", summary: "", iconAssetPath: "generic-box", runtimeImage: { ref: null }, architectures: ["x86_64"], ports: [], resources: { cpu: 1, memoryMiB: 128 }, custom: true, ...over,
});

describe("an image of one's own in a deployment", () => {
  const web = cls("web", {
    ports: [{ id: "http", name: "http", direction: "input", type: "http", optional: true, multiplicity: "many", number: 8080 }],
    runtime: { kind: "incus-oci-container", availability: "stateful", image: { registry: "https://ghcr.io", reference: `acme/shop@${digest}` }, volumes: [{ name: "data", sizeMiB: 1024, path: "/data", owner: { uid: 1000, gid: 1000 } }] },
  });

  it("opens the number its port names, also for a type without a usual one and for metrics", () => {
    const client = cls("client", { ports: [{ id: "out", name: "out", direction: "output", type: "http", optional: true, multiplicity: "many" }] });
    let a = addModule(addModule(createEmptyAssembly("shop"), client, { x: 0, y: 0 }).assembly, web, { x: 300, y: 0 }).assembly;
    const [from, to] = a.spec.modules.map((m) => m.id) as [string, string];
    const c = connect(a, { moduleId: from, portId: "out" }, { moduleId: to, portId: "http" });
    if ("error" in c) throw new Error(c.error.message);
    a = c.assembly;
    expect(compileNetwork(a, "shop").intents[0]).toMatchObject({ transport: "tcp", number: 8080 });
    expect(compileNetwork(updatePort(a, to, "http", { number: undefined }), "shop").intents[0]?.number).toBe(80);
    const tcp = compileNetwork(updatePort(a, to, "http", { type: "tcp" }), "shop");
    expect([tcp.intents[0]?.number, tcp.warnings]).toEqual([8080, []]);

    const collector = cls("collector", { ports: [{ id: "scrape", name: "scrape", direction: "input", type: "metrics", optional: true, multiplicity: "many" }] });
    const app = cls("app", { ports: [{ id: "mon", name: "mon", direction: "output", type: "metrics", optional: true, multiplicity: "many", number: 9400 }] });
    const b = addModule(addModule(createEmptyAssembly("mon"), app, { x: 0, y: 0 }).assembly, collector, { x: 300, y: 0 }).assembly;
    const d = connect(b, { moduleId: b.spec.modules[0]!.id, portId: "mon" }, { moduleId: b.spec.modules[1]!.id, portId: "scrape" });
    if ("error" in d) throw new Error(d.error.message);
    const plan = compileNetwork(d.assembly, "mon");
    expect([plan.intents[0]?.number, plan.warnings]).toEqual([9400, []]);
  });

  it("asks for a volume that belongs to the image's user", () => {
    const r = instanceRequestFor(web, {}, { project: "p", name: "web" });
    expect(r.ok && r.request.volumes).toEqual([{ name: "data", sizeMib: 1024, path: "/data", owner: { uid: 1000, gid: 1000 } }]);
  });
});
