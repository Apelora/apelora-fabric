import { existsSync, readFileSync, readdirSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { MODULE_CLASSES, lookupClass, sampleCommerceStack, sampleNetworkedStack } from "./index";
import { ROLES } from "./roles";
import { CATALOG_TREE } from "./taxonomy";
import {
  ModuleClassSchema as ClassSchema, CATEGORIES, SUBCATEGORIES, PORT_TYPES, compileNetwork, effectiveValue as effVal, validateProperty as valProp, minHeightForPorts, portTypesCompatible,
  addShape, duplicateShape, moveShapes, orderShape, removeShapes, resizeShape, shapeContents, updateShape, zoneAround, SHAPE_PALETTE, ShapeSchema,
  addModule, addPort, alignNodes, ensureNics, groupModules, groupCandidates, ungroupModule, usedCustomClasses, ModuleClassSchema, type ModuleClass, cableToTag, explainTag, removeModules as removeApps, renameTag, tagNet, tagPort, tagToCable, untagPort, effectiveValue, resetConfig, setConfig, validateProperty, disconnectPort, extractSubset, findFreeSpot, insertSubset, connect, createEmptyAssembly, disconnect, effectiveSize, minModuleHeight, movePort,
  PROXY_OUTPUT_TYPES, parseAssembly, removeModules, removePort, resizeNode, serializeAssembly, setDensity, validateAssembly,
} from "@apelora/assembly-model";

const lookup = lookupClass;
const app = lookupClass("nodejs", "1.0.0")!;
const pg = lookupClass("postgresql", "1.0.0")!;

describe("geometry", () => {
  it("fits two ports in the compact 96px card and grows from three rows", () => {
    expect(minModuleHeight(1, 2)).toBe(96);
    expect(minModuleHeight(2, 2)).toBe(96);
    expect(minModuleHeight(3, 1)).toBe(114);
    expect(minModuleHeight(8, 0)).toBe(204);
  });
});

describe("sample assembly", () => {
  it("has seven modules, seven connections and no diagnostics", () => {
    const a = sampleCommerceStack();
    expect(a.spec.modules).toHaveLength(7);
    expect(a.spec.connections).toHaveLength(7);
    expect(validateAssembly(a, lookup)).toEqual([]);
  });
  it("all catalog classes are valid and have unique port ids", () => {
    for (const c of MODULE_CLASSES) expect(new Set(c.ports.map((p) => p.id)).size).toBe(c.ports.length);
  });
});

describe("connections", () => {
  const base = () => {
    let a = createEmptyAssembly("t");
    const w = addModule(a, app, { x: 0, y: 0 }); a = w.assembly;
    const d = addModule(a, pg, { x: 300, y: 0 }); a = d.assembly;
    return { a, w: w.id, d: d.id };
  };
  it("accepts output → input of the same type", () => {
    const { a, w, d } = base();
    expect("assembly" in connect(a, { moduleId: w, portId: "db" }, { moduleId: d, portId: "postgres" })).toBe(true);
  });
  it("rejects wrong direction, type mismatch, self and duplicates with a reason", () => {
    const { a, w, d } = base();
    const rev = connect(a, { moduleId: d, portId: "postgres" }, { moduleId: w, portId: "http" });
    expect("error" in rev && rev.error.code).toBe("direction");
    const mism = connect(a, { moduleId: w, portId: "db" }, { moduleId: w, portId: "http" });
    expect("error" in mism && mism.error.code).toBe("self-connection");
    const ok = connect(a, { moduleId: w, portId: "db" }, { moduleId: d, portId: "postgres" });
    if (!("assembly" in ok)) throw new Error("expected valid");
    const dup = connect(ok.assembly, { moduleId: w, portId: "db" }, { moduleId: d, portId: "postgres" });
    expect("error" in dup && ["duplicate", "source-full"]).toContain("error" in dup ? dup.error.code : "");
    const typ = connect(a, { moduleId: d, portId: "metrics" }, { moduleId: w, portId: "http" });
    expect("error" in typ && typ.error.code).toBe("type-mismatch");
  });
  it("rejects stale ports", () => {
    const { a, w, d } = base();
    const r = connect(a, { moduleId: w, portId: "nope" }, { moduleId: d, portId: "postgres" });
    expect("error" in r && r.error.code).toBe("port-missing");
  });
});

describe("ports and layout", () => {
  it("adding ports grows only the affected node, only when needed", () => {
    let a = sampleCommerceStack();
    const target = a.spec.modules.find((x) => x.classRef.name === "grafana")!;
    const other = a.editor.nodes.find((n) => n.id !== target.id)!;
    for (let i = 0; i < 4; i++) a = addPort(a, target.id, "input").assembly;
    const n = a.editor.nodes.find((x) => x.id === target.id)!;
    const inst = a.spec.modules.find((x) => x.id === target.id)!;
    expect(n.height).toBeGreaterThan(96);
    expect(effectiveSize(n, inst.ports, "compact").height).toBe(n.height);
    expect(a.editor.nodes.find((x) => x.id === other.id)!.height).toBe(other.height);
    expect(a.editor.nodes.find((x) => x.id === target.id)!.width).toBe(128);
  });
  it("removing a port removes only its connections; reordering keeps connections", () => {
    let a = sampleCommerceStack();
    const lb = a.spec.modules.find((x) => x.classRef.name === "haproxy")!;
    const before = a.spec.connections.length;
    const moved = movePort(a, lb.id, "frontend", 1);
    expect(moved.spec.connections).toEqual(a.spec.connections);
    a = removePort(a, lb.id, "backend");
    expect(a.spec.connections.length).toBe(before - 2);
  });
  it("density keeps manually resized nodes", () => {
    let a = sampleCommerceStack();
    const id = a.spec.modules[0]!.id;
    a = resizeNode(a, id, { width: 200, height: 160 });
    a = setDensity(a, "expanded");
    expect(a.editor.nodes.find((n) => n.id === id)).toMatchObject({ width: 200, height: 160, custom: true });
    expect(a.editor.nodes.find((n) => n.id !== id)).toMatchObject({ width: 178, height: 150 });
  });
  it("density scales positions so spacing is preserved", () => {
    const a = sampleCommerceStack();
    const b = setDensity(a, "expanded");
    const [n0, n1] = [a.editor.nodes[0]!, a.editor.nodes[1]!];
    const [m0, m1] = [b.editor.nodes[0]!, b.editor.nodes[1]!];
    expect(Math.abs((m1.x - m0.x) - (n1.x - n0.x) * (178 / 128))).toBeLessThanOrEqual(1);
    expect(setDensity(b, "compact").editor.nodes.every((n, i) => Math.abs(n.x - a.editor.nodes[i]!.x) <= 2)).toBe(true);
  });
  it("deleting a module deletes its edges and layout", () => {
    const a0 = sampleCommerceStack();
    const db = a0.spec.modules.find((x) => x.classRef.name === "postgresql")!;
    const a = removeModules(a0, [db.id]);
    expect(a.spec.connections).toHaveLength(5);
    expect(a.editor.nodes.some((n) => n.id === db.id)).toBe(false);
    expect(disconnect(a0, a0.spec.connections.map((c) => c.id)).spec.connections).toEqual([]);
  });
});

describe("serialization", () => {
  it("round-trips deterministically", () => {
    const a = sampleCommerceStack();
    const text = serializeAssembly(a);
    const r = parseAssembly(text);
    expect(r.ok).toBe(true);
    if (r.ok) expect(serializeAssembly(r.assembly)).toBe(text);
  });
  it("rejects malformed, hostile and inconsistent input without throwing", () => {
    expect(parseAssembly("{not json").ok).toBe(false);
    expect(parseAssembly("{}").ok).toBe(false);
    expect(parseAssembly("x".repeat(10), 5).ok).toBe(false);
    const bad = JSON.parse(serializeAssembly(sampleCommerceStack()));
    bad.editor.nodes[0].x = "NaN";
    expect(parseAssembly(JSON.stringify(bad)).ok).toBe(false);
    const orphan = JSON.parse(serializeAssembly(sampleCommerceStack()));
    orphan.editor.nodes.push({ id: "ghost-01", x: 0, y: 0, width: 128, height: 96, custom: false });
    expect(parseAssembly(JSON.stringify(orphan)).ok).toBe(false);
  });
  it("flags a required input that is not connected", () => {
    let a = createEmptyAssembly("t");
    a = addModule(a, app, { x: 0, y: 0 }).assembly;
    expect(validateAssembly(a, lookup).some((d) => d.code === "required-port-unconnected")).toBe(true);
  });
});

describe("placement", () => {
  it("click-add avoids overlapping existing nodes", () => {
    const a = sampleCommerceStack();
    const first = a.editor.nodes[0]!;
    const spot = findFreeSpot(a, { x: first.x, y: first.y }, { width: 128, height: 96 });
    expect(a.editor.nodes.some((n) => spot.x < n.x + n.width && spot.x + 128 > n.x && spot.y < n.y + n.height && spot.y + 96 > n.y)).toBe(false);
  });
});

describe("context-menu operations", () => {
  it("duplicate keeps only cables between the copied modules and gives fresh ids", () => {
    const a = sampleCommerceStack();
    const ids = a.spec.modules.filter((x) => ["haproxy", "nginx"].includes(x.classRef.name)).map((x) => x.id);
    const sub = extractSubset(a, ids);
    expect(sub.connections.length).toBe(2); // haproxy → each nginx
    const r = insertSubset(a, sub, { x: 24, y: 24 });
    expect(r.ids.length).toBe(3);
    expect(new Set(r.assembly.spec.modules.map((x) => x.id)).size).toBe(10);
    expect(r.assembly.spec.connections.length).toBe(9);
    expect(new Set(r.assembly.spec.connections.map((c) => c.id)).size).toBe(9);
    expect(validateAssembly(r.assembly, lookup).filter((d) => d.code !== "required-port-unconnected")).toEqual([]);
  });
  it("disconnecting a port removes only its cables", () => {
    const a = sampleCommerceStack();
    const pg = a.spec.modules.find((x) => x.classRef.name === "postgresql")!;
    expect(disconnectPort(a, pg.id, "postgres").spec.connections.length).toBe(5);
  });
  it("aligns nodes", () => {
    const a = sampleCommerceStack();
    const ids = a.editor.nodes.map((n) => n.id);
    const l = alignNodes(a, ids, "left");
    expect(new Set(l.editor.nodes.map((n) => n.x)).size).toBe(1);
    const t = alignNodes(a, ids, "top");
    expect(new Set(t.editor.nodes.map((n) => n.y)).size).toBe(1);
  });
});

describe("configuration properties", () => {
  const pg = lookupClass("postgresql", "1.0.0")!;
  const prop = (id: string) => pg.properties!.find((p) => p.id === id)!;
  it("validates each type with an actionable hint", () => {
    expect(validateProperty(prop("max-connections"), 100)).toBeNull();
    expect(validateProperty(prop("max-connections"), 5)?.message).toMatch(/at least 10/);
    expect(validateProperty(prop("max-connections"), 12.5)?.message).toMatch(/whole number/);
    expect(validateProperty(prop("version"), "99")?.hint).toMatch(/15, 16, 17/);
    expect(validateProperty(prop("database"), "")?.message).toMatch(/required/);
    expect(validateProperty(prop("password-secret"), "Hunter2 password!")?.hint).toMatch(/Never paste/);
    expect(validateProperty(prop("password-secret"), "db-password")).toBeNull();
  });
  it("stores only overrides; defaults apply otherwise; reset removes them", () => {
    let a = sampleCommerceStack();
    const id = a.spec.modules.find((x) => x.classRef.name === "postgresql")!.id;
    expect(effectiveValue(prop("version"), a.spec.modules.find((x) => x.id === id)!.config)).toBe("17");
    a = setConfig(a, id, "version", "16");
    expect(a.spec.modules.find((x) => x.id === id)!.config).toEqual({ version: "16" });
    a = setConfig(a, id, "version", undefined);
    expect(a.spec.modules.find((x) => x.id === id)!.config).toBeUndefined();
    a = resetConfig(setConfig(a, id, "database", "shop"), id);
    expect(a.spec.modules.find((x) => x.id === id)!.config).toBeUndefined();
  });
  it("assembly validation reports invalid configuration and round-trips it", () => {
    let a = sampleCommerceStack();
    const id = a.spec.modules.find((x) => x.classRef.name === "postgresql")!.id;
    a = setConfig(a, id, "max-connections", 3);
    expect(validateAssembly(a, lookup).some((d) => d.code === "config-invalid" && d.moduleId === id)).toBe(true);
    a = setConfig(a, id, "max-connections", 250);
    expect(validateAssembly(a, lookup)).toEqual([]);
    const r = parseAssembly(serializeAssembly(a));
    expect(r.ok && r.assembly.spec.modules.find((x) => x.id === id)!.config).toEqual({ "max-connections": 250 });
  });
});

describe("link tags", () => {
  const web = (a: ReturnType<typeof sampleCommerceStack>) => a.spec.modules.filter((x) => x.classRef.name === "nginx").map((x) => x.id);
  const mk = () => {
    let a = createEmptyAssembly("t");
    const g = addModule(a, lookupClass("grafana", "1.0.0")!, { x: 0, y: 0 }); a = g.assembly;
    const p = addModule(a, lookupClass("postgresql", "1.0.0")!, { x: 300, y: 0 }); a = p.assembly;
    return { a, g: g.id, p: p.id };
  };
  it("joins an output and an input by name and drops the required-input error", () => {
    const { a, g, p } = mk();
    let r = tagPort(a, { moduleId: g, portId: "source" }, "db");
    if (!("assembly" in r)) throw new Error("expected ok");
    r = tagPort(r.assembly, { moduleId: p, portId: "postgres" }, "db");
    if (!("assembly" in r)) throw new Error("expected ok");
    expect(tagNet(r.assembly, "db")).toHaveLength(2);
    const diags = validateAssembly(r.assembly, lookup);
    expect(diags.some((d) => d.code === "required-port-unconnected" && d.moduleId === p)).toBe(false);
    expect(diags.some((d) => d.code.startsWith("tag-"))).toBe(false);
  });
  it("rejects bad names and incompatible protocols with a reason", () => {
    const { a, g, p } = mk();
    expect(explainTag(a, { moduleId: g, portId: "source" }, "Bad Name")?.code).toBe("tag-name");
    const r = tagPort(a, { moduleId: g, portId: "source" }, "x");
    if (!("assembly" in r)) throw new Error();
    // postgres output cannot feed an http input
    const bad = explainTag(r.assembly, { moduleId: p, portId: "metrics" }, "x");
    expect(bad).toBeNull(); // output + output is fine
    const web1 = addModule(r.assembly, lookupClass("nginx", "1.0.0")!, { x: 0, y: 200 });
    expect(explainTag(web1.assembly, { moduleId: web1.id, portId: "http" }, "x")?.code).toBe("tag-type");
  });
  it("warns about tags without a source or a listener", () => {
    const { a, g } = mk();
    const r = tagPort(a, { moduleId: g, portId: "source" }, "orphan");
    if (!("assembly" in r)) throw new Error();
    expect(validateAssembly(r.assembly, lookup).some((d) => d.code === "tag-no-target")).toBe(true);
  });
  it("converts a cable to a tag and back; untag and module removal clean up", () => {
    const a = sampleCommerceStack();
    const conn = a.spec.connections[0]!;
    const r = cableToTag(a, conn.id, "edge");
    if (!("assembly" in r)) throw new Error("expected ok");
    expect(r.assembly.spec.connections.length).toBe(6);
    expect(tagNet(r.assembly, "edge")).toHaveLength(2);
    const back = tagToCable(r.assembly, "edge");
    if (!("assembly" in back)) throw new Error("expected ok");
    expect(back.assembly.spec.connections.length).toBe(7);
    expect(back.assembly.spec.links).toBeUndefined();
    expect(untagPort(r.assembly, conn.source).spec.links).toHaveLength(1);
    expect(removeApps(r.assembly, [conn.source.moduleId]).spec.links ?? []).toHaveLength(1);
    void web; void renameTag;
  });
  it("round-trips through JSON", () => {
    const a = sampleCommerceStack();
    const r = cableToTag(a, a.spec.connections[0]!.id, "edge");
    if (!("assembly" in r)) throw new Error();
    const p = parseAssembly(serializeAssembly(r.assembly));
    expect(p.ok && p.assembly.spec.links?.length).toBe(2);
  });
});

describe("network interface (NIC)", () => {
  it("every built-in module has a net terminal; the Network module offers net outputs", () => {
    for (const c of MODULE_CLASSES) {
      const net = c.ports.find((p) => p.id === "net");
      expect(net, `${c.id} has net`).toBeDefined();
      if (c.id === "network") expect(net!.direction).toBe("output");
      else expect(net).toMatchObject({ direction: "input", type: "network", optional: true, multiplicity: "one" });
    }
  });
  it("a NIC can plug into a network by cable, and a second cable is refused", () => {
    let a = createEmptyAssembly("t");
    const n = addModule(a, lookupClass("network", "1.0.0")!, { x: 0, y: 0 }); a = n.assembly;
    const w = addModule(a, lookupClass("nginx", "1.0.0")!, { x: 200, y: 0 }); a = w.assembly;
    const r = connect(a, { moduleId: n.id, portId: "net" }, { moduleId: w.id, portId: "net" });
    if (!("assembly" in r)) throw new Error("expected ok");
    const again = connect(r.assembly, { moduleId: n.id, portId: "net" }, { moduleId: w.id, portId: "net" });
    expect("error" in again).toBe(true);
    // a service port is not a NIC
    expect("error" in connect(a, { moduleId: n.id, portId: "net" }, { moduleId: w.id, portId: "http" })).toBe(true);
  });
  it("migrates older assemblies that lack the interface", () => {
    const a = sampleCommerceStack();
    const stripped = { ...a, spec: { ...a.spec, modules: a.spec.modules.map((x) => ({ ...x, ports: x.ports.filter((p) => p.id !== "net") })) } };
    const fixed = ensureNics(stripped, lookup);
    expect(fixed.spec.modules.every((x) => x.ports.some((p) => p.id === "net"))).toBe(true);
    expect(ensureNics(fixed, lookup)).toBe(fixed);
  });
});

describe("components (group / ungroup)", () => {
  const stack = () => sampleCommerceStack();
  const pick = (a: ReturnType<typeof stack>, names: string[]) => a.spec.modules.filter((x) => names.includes(x.classRef.name)).map((x) => x.id);
  const expose = (a: ReturnType<typeof stack>, ids: string[]) => groupCandidates(a, ids).filter((c) => c.external).map((c, i) => ({ inner: { moduleId: c.module.id, portId: c.port.id }, name: `${c.port.name}${i}` }));

  it("lists terminals that link outside the selection as candidates", () => {
    const a = stack();
    const ids = pick(a, ["haproxy", "nginx"]);
    const ext = groupCandidates(a, ids).filter((c) => c.external);
    expect(ext.map((c) => `${c.module.classRef.name}.${c.port.id}`).sort()).toEqual(["haproxy.frontend", "nginx.upstream", "nginx.upstream"]);
  });

  it("groups three modules into one component, re-plugging external cables", () => {
    const a = stack();
    const ids = pick(a, ["haproxy", "nginx"]);
    const r = groupModules(a, ids, "Web tier", expose(a, ids), new Set());
    if (!r.ok) throw new Error(r.errors.join("; "));
    expect(r.dropped).toBe(0);
    expect(r.assembly.spec.modules).toHaveLength(5);
    const inst = r.assembly.spec.modules.find((x) => x.id === r.instanceId)!;
    expect(inst.ports.some((p) => p.id === "net")).toBe(true);
    expect(r.assembly.spec.connections).toHaveLength(5); // gateway→comp, comp→app ×2, app→pg, grafana→pg
    expect(ModuleClassSchema.safeParse(r.cls).success).toBe(true);
    expect(r.cls.resources.cpu).toBe(3);
    const lk = (name: string, v: string) => (name === r.cls.id ? r.cls : lookupClass(name, v));
    expect(validateAssembly(r.assembly, lk)).toEqual([]);
    // round-trips through JSON
    const parsed = parseAssembly(serializeAssembly(r.assembly));
    expect(parsed.ok).toBe(true);
  });

  it("drops cables to terminals that are not exposed and counts them; rejects bad input", () => {
    const a = stack();
    const ids = pick(a, ["haproxy", "nginx"]);
    const only = expose(a, ids).slice(0, 1); // just the load balancer frontend
    const r = groupModules(a, ids, "Web tier", only, new Set());
    if (!r.ok) throw new Error("expected ok");
    expect(r.dropped).toBe(2);
    expect(groupModules(a, ids.slice(0, 1), "x", [], new Set()).ok).toBe(false);
    expect(groupModules(a, ids, "  ", only, new Set()).ok).toBe(false);
    const dup = groupModules(a, ids, "Dup", [{ ...only[0]!, name: "a" }, { inner: { moduleId: ids[1]!, portId: "upstream" }, name: "up" }, { inner: { moduleId: ids[2]!, portId: "upstream" }, name: "UP" }], new Set());
    expect(dup.ok).toBe(false);
  });

  it("ungroup restores the modules, internal cables and external cables", () => {
    const a = stack();
    const ids = pick(a, ["haproxy", "nginx"]);
    const g = groupModules(a, ids, "Web tier", expose(a, ids), new Set());
    if (!g.ok) throw new Error();
    const u = ungroupModule(g.assembly, g.instanceId, g.cls);
    if ("error" in u) throw new Error(u.error);
    expect(u.assembly.spec.modules).toHaveLength(7);
    expect(u.assembly.spec.connections).toHaveLength(7);
    expect(new Set(u.assembly.spec.connections.map((c) => c.id)).size).toBe(7);
    const lk = (n: string, v: string) => lookupClass(n, v);
    expect(validateAssembly(u.assembly, lk)).toEqual([]);
  });

  it("the component NIC maps onto every inner NIC; exports include nested custom classes", () => {
    const a = stack();
    const ids = pick(a, ["haproxy", "nginx"]);
    const g = groupModules(a, ids, "Web tier", expose(a, ids), new Set());
    if (!g.ok) throw new Error();
    expect(g.cls.composition!.exposes.find((e) => e.port === "net")!.inner).toHaveLength(3);
    const lk = (n: string, v: string): ModuleClass | undefined => (n === g.cls.id ? g.cls : lookupClass(n, v));
    expect(usedCustomClasses(g.assembly, lk).map((c) => c.id)).toEqual([g.cls.id]);
  });
});

describe("components and the network", () => {
  it("a component inherits the shared network tag of its inner NICs and passes it back on ungroup", () => {
    const a = sampleNetworkedStack();
    const ids = a.spec.modules.filter((x) => ["haproxy", "nginx"].includes(x.classRef.name)).map((x) => x.id);
    const ext = groupCandidates(a, ids).filter((c) => c.external).map((c, i) => ({ inner: { moduleId: c.module.id, portId: c.port.id }, name: `${c.port.name}${i}` }));
    const g = groupModules(a, ids, "Web tier", ext, new Set());
    if (!g.ok) throw new Error(g.errors.join("; "));
    const nicLink = (g.assembly.spec.links ?? []).find((l) => l.endpoint.moduleId === g.instanceId && l.endpoint.portId === "net");
    expect(nicLink?.tag).toBe("lan");
    const lk = (n: string, v: string) => (n === g.cls.id ? g.cls : lookupClass(n, v));
    expect(validateAssembly(g.assembly, lk)).toEqual([]);
    // retag the component's NIC, then ungroup: every inner NIC follows the component
    let re = g.assembly;
    const r = renameTag(re, "lan", "backbone");
    if (!("assembly" in r)) throw new Error("rename failed");
    re = r.assembly;
    const u = ungroupModule(re, g.instanceId, g.cls);
    if ("error" in u) throw new Error(u.error);
    const inner = u.assembly.spec.modules.filter((x) => ["haproxy", "nginx"].includes(x.classRef.name)).map((x) => x.id);
    for (const id of inner) expect((u.assembly.spec.links ?? []).find((l) => l.endpoint.moduleId === id && l.endpoint.portId === "net")?.tag).toBe("backbone");
    expect(validateAssembly(u.assembly, lookup)).toEqual([]);
  });
});

describe("catalog quality", () => {
  const classes = [...MODULE_CLASSES];
  it("has at least 60 modules with unique ids", () => {
    expect(classes.length).toBeGreaterThanOrEqual(60);
    expect(new Set(classes.map((c) => c.id)).size).toBe(classes.length);
  });
  it("every class is schema-valid, in a known category, with a bundled icon", () => {
    for (const c of classes) {
      expect(ClassSchema.safeParse(c).success, `${c.id} schema`).toBe(true);
      expect(CATEGORIES).toContain(c.category);
      expect(existsSync(new URL(`../assets/logos/${c.iconAssetPath}.svg`, import.meta.url)), `${c.id} icon ${c.iconAssetPath}`).toBe(true);
    }
  });
  it("follows the port placement convention", () => {
    for (const c of classes) {
      const ins = c.ports.filter((q) => q.direction === "input");
      const outs = c.ports.filter((q) => q.direction === "output");
      expect(new Set(c.ports.map((q) => q.id)).size, `${c.id} unique port ids`).toBe(c.ports.length);
      if (c.id !== "network") expect(ins[ins.length - 1]!.id, `${c.id}: net is the last input`).toBe("net");
      expect(ins.length, `${c.id} inputs`).toBeLessThanOrEqual(3);
      expect(outs.length, `${c.id} outputs`).toBeLessThanOrEqual(4);
      const monIdx = outs.findIndex((q) => q.id === "mon");
      if (monIdx >= 0) { expect(outs[monIdx]!.type).toBe("metrics"); expect(monIdx, `${c.id}: mon is the last output`).toBe(outs.length - 1); }
      for (const q of c.ports) { expect(PORT_TYPES).toContain(q.type); expect(q.name.length, `${c.id}.${q.id} short name`).toBeLessThanOrEqual(8); }
      expect(minHeightForPorts(c.ports), `${c.id} height`).toBeLessThanOrEqual(60 + 18 * 4);
    }
  });
  it("defaults of every configuration property satisfy their own rules", () => {
    for (const c of classes) {
      const ids = new Set<string>();
      for (const pr of c.properties ?? []) {
        expect(ids.has(pr.id), `${c.id} duplicate property ${pr.id}`).toBe(false);
        ids.add(pr.id);
        expect(valProp(pr, effVal(pr, undefined)), `${c.id}.${pr.id}`).toBeNull();
      }
    }
  });
  it("every metrics output can feed Prometheus", () => {
    const prom = lookupClass("prometheus", "1.0.0")!.ports.find((q) => q.id === "scrape")!;
    for (const c of classes) for (const q of c.ports.filter((x) => x.id === "mon")) expect(portTypesCompatible(q.type, prom.type), c.id).toBe(true);
  });
  it("identity providers and Microsoft Windows modules exist; no Microsoft artwork is bundled", () => {
    for (const id of ["keycloak", "authelia", "authentik", "pocketid", "openldap", "zitadel"]) expect(lookupClass(id, "1.0.0")?.category, id).toBe("Security & identity");
    const win = classes.filter((c) => c.category === "Microsoft Windows");
    expect(win.map((c) => c.id)).toEqual(expect.arrayContaining(["windows-server", "windows-11", "windows-10", "active-directory", "iis", "sql-server", "dotnet", "smb-files", "rd-gateway", "exchange"]));
    for (const c of win) expect(["dotnet"].includes(c.iconAssetPath) || c.iconAssetPath.startsWith("generic-"), `${c.id} icon ${c.iconAssetPath}`).toBe(true);
    for (const c of win.filter((x) => x.id !== "dotnet")) expect(c.summary.length).toBeGreaterThan(10);
    expect(CATEGORIES[0]).toBe("Custom");
  });
  it("requested favourites exist: Kafka, HAProxy, Apache httpd, CouchDB, Redis, MongoDB, MySQL, Cassandra", () => {
    for (const id of ["kafka", "haproxy", "apache", "couchdb", "redis", "mongodb", "mysql", "cassandra", "elasticsearch", "traefik", "envoy"]) expect(lookupClass(id, "1.0.0"), id).toBeDefined();
  });
  it("requested additions exist: FRRouting for routing and common open-source infrastructure", () => {
    expect(lookupClass("frr", "1.0.0")).toMatchObject({ category: "Networking", subcategory: "Routing" });
    for (const id of ["bird", "keepalived", "coredns", "powerdns", "unbound", "kea", "strongswan", "valkey", "ferretdb", "garage", "seaweedfs", "loki", "tempo", "vector", "alertmanager", "node-exporter", "openbao", "step-ca", "forgejo", "woodpecker", "mattermost"]) expect(lookupClass(id, "1.0.0"), id).toBeDefined();
  });
});

describe("taxonomy", () => {
  const classes = [...MODULE_CLASSES];
  it("places every built-in class once, in a known category and subcategory, never in Custom", () => {
    const placed = Object.values(CATALOG_TREE).flatMap((subs) => Object.values(subs).flat());
    expect([...placed].sort()).toEqual(classes.map((c) => c.id).sort());
    for (const c of classes) {
      expect(c.category, c.id).not.toBe("Custom");
      expect(SUBCATEGORIES[c.category], `${c.id}: ${c.subcategory}`).toContain(c.subcategory);
    }
  });
  it("uses exactly the model's subcategories, in the same order, each holding a handful of tiles", () => {
    for (const cat of CATEGORIES.filter((x) => x !== "Custom")) {
      const tree = CATALOG_TREE[cat as Exclude<typeof cat, "Custom">];
      expect(Object.keys(tree), cat).toEqual([...SUBCATEGORIES[cat]]);
      for (const [sub, ids] of Object.entries(tree)) {
        expect(ids.length, `${cat} › ${sub}`).toBeGreaterThanOrEqual(2);
        expect(ids.length, `${cat} › ${sub}`).toBeLessThanOrEqual(8);
      }
    }
  });
  it("lists classes in menu order: by category, then subcategory, then position", () => {
    const order = classes.map((c) => `${CATEGORIES.indexOf(c.category)}.${SUBCATEGORIES[c.category].indexOf(c.subcategory!)}`);
    const rank = (k: string) => k.split(".").map(Number) as [number, number];
    for (let i = 1; i < order.length; i++) {
      const [a1, a2] = rank(order[i - 1]!);
      const [b1, b2] = rank(order[i]!);
      expect(a1 < b1 || (a1 === b1 && a2 <= b2), `${classes[i]!.id} is out of menu order`).toBe(true);
    }
  });
});

describe("connections between catalog classes", () => {
  const classes = [...MODULE_CLASSES];
  it("a peer, replication or bridge output links to another module of the same class", () => {
    for (const c of classes) {
      for (const out of c.ports.filter((q) => q.direction === "output" && ["peer", "repl", "primary", "bridge"].includes(q.id))) {
        const ins = c.ports.filter((q) => q.direction === "input" && q.type !== "network");
        expect(ins.some((q) => portTypesCompatible(out.type, q.type)), `${c.id}.${out.id} (${out.type}) has no matching input on ${c.id}`).toBe(true);
      }
    }
  });
  it("brokers take producers and consumers on one client input; their outputs only link brokers", () => {
    for (const id of ["kafka", "pulsar", "nats", "activemq", "rabbitmq", "mosquitto"]) {
      const c = lookupClass(id, "1.0.0")!;
      const outs = c.ports.filter((q) => q.direction === "output" && q.type !== "metrics");
      for (const q of outs) expect(["peer", "bridge"], `${id}.${q.id}`).toContain(q.id);
      const clients = c.ports.filter((q) => q.direction === "input" && q.type !== "network");
      expect(clients, id).toHaveLength(1);
      expect(clients[0]!.description, id).toMatch(/consumers|subscribers/);
    }
  });
  it("a dashboard reads Prometheus: Grafana's query output reaches Prometheus's API, never the reverse", () => {
    let a = createEmptyAssembly("t");
    const g = addModule(a, lookupClass("grafana", "1.0.0")!, { x: 0, y: 0 }); a = g.assembly;
    const p = addModule(a, lookupClass("prometheus", "1.0.0")!, { x: 300, y: 0 }); a = p.assembly;
    const r = connect(a, { moduleId: g.id, portId: "query" }, { moduleId: p.id, portId: "api" });
    if (!("assembly" in r)) throw new Error(r.error.message);
    const plan = compileNetwork(r.assembly, "t", lookupClass);
    expect(plan.intents.map((i) => `${i.from}->${i.to} ${i.protocol}`)).toEqual([`${g.id}->${p.id} http`]);
    expect(lookupClass("prometheus", "1.0.0")!.ports.filter((q) => q.direction === "output" && q.type === "http").map((q) => q.id)).toEqual(["alerts"]);
  });
  it("a new routing daemon peers over BGP with another one, on TCP 179", () => {
    let a = createEmptyAssembly("t");
    const f = addModule(a, lookupClass("frr", "1.0.0")!, { x: 0, y: 0 }); a = f.assembly;
    const b = addModule(a, lookupClass("bird", "1.0.0")!, { x: 300, y: 0 }); a = b.assembly;
    const r = connect(a, { moduleId: f.id, portId: "routes" }, { moduleId: b.id, portId: "peer" });
    if (!("assembly" in r)) throw new Error(r.error.message);
    expect(compileNetwork(r.assembly, "t", lookupClass).intents.map((i) => `${i.transport}/${i.number}`)).toEqual(["tcp/179"]);
    expect("error" in connect(a, { moduleId: f.id, portId: "routes" }, { moduleId: b.id, portId: "net" })).toBe(true);
  });
});

describe("logo provenance", () => {
  const attribution = readFileSync(new URL("../assets/logos/ATTRIBUTION.md", import.meta.url), "utf8");
  it("every bundled brand mark is listed with its source and licence; original icons are named as ours", () => {
    const files = readdirSync(new URL("../assets/logos/", import.meta.url)).filter((f) => f.endsWith(".svg"));
    for (const f of files) {
      if (f.startsWith("generic-") || ["gateway.svg", "haproxy.svg", "linux-base.svg"].includes(f)) {
        expect(attribution, f).toMatch(f.startsWith("generic-") ? /`generic-\*\.svg` set/ : new RegExp(`\`${f.replace(".", "\\.")}\``));
        continue;
      }
      const row = attribution.split("\n").find((l) => l.startsWith(`| ${f} |`));
      expect(row, `${f} is not listed in ATTRIBUTION.md`).toBeDefined();
      expect(row!.split("|").length, `${f}: product, source and licence columns`).toBeGreaterThanOrEqual(6);
    }
  });
  it("every logo is a small, local SVG without scripts or outside references", () => {
    for (const c of MODULE_CLASSES) {
      const svg = readFileSync(new URL(`../assets/logos/${c.iconAssetPath}.svg`, import.meta.url), "utf8");
      expect(svg.startsWith("<svg "), c.iconAssetPath).toBe(true);
      expect(svg, c.iconAssetPath).toMatch(/viewBox="0 0 24 24"/);
      expect(svg, c.iconAssetPath).not.toMatch(/<script|foreignObject|href=|url\(/i);
      expect(svg.length, c.iconAssetPath).toBeLessThan(20_000);
    }
  });
});

describe("zones and shapes", () => {
  it("adds the four shape kinds with valid defaults and unique ids", () => {
    let a = createEmptyAssembly("t");
    const ids: string[] = [];
    for (const kind of ["rect", "ellipse", "rounded", "triangle"] as const) {
      const r = addShape(a, kind, { x: 10, y: 20, width: 200, height: 120 });
      a = r.assembly; ids.push(r.id);
    }
    expect(new Set(ids).size).toBe(4);
    const shapes = a.editor.shapes!;
    for (const s of shapes) expect(ShapeSchema.safeParse(s).success, s.id).toBe(true);
    expect(shapes.find((s) => s.kind === "rounded")!.radius).toBeGreaterThan(0);
    expect(new Set(shapes.map((s) => s.fill)).size).toBeGreaterThan(1); // palette cycles
    expect(SHAPE_PALETTE.length).toBeGreaterThanOrEqual(8);
  });
  it("wraps a selection in a zone big enough to contain it, and reports its contents", () => {
    const a = sampleCommerceStack();
    const ids = a.spec.modules.filter((x) => ["haproxy", "nginx"].includes(x.classRef.name)).map((x) => x.id);
    for (const kind of ["rect", "ellipse", "rounded", "triangle"] as const) {
      const z = zoneAround(a, ids, kind)!;
      const inside = shapeContents(z.assembly, z.id);
      // a triangle is wider than the selection, so it may also cover neighbours; the others must match exactly
      if (kind === "triangle") expect(inside).toEqual(expect.arrayContaining(ids));
      else expect(inside.sort(), kind).toEqual([...ids].sort());
    }
    // a module outside the zone is not carried
    const z = zoneAround(a, ids, "rect")!;
    expect(shapeContents(z.assembly, z.id)).not.toContain(a.spec.modules.find((x) => x.classRef.name === "grafana")!.id);
  });
  it("updates, moves, resizes, orders, duplicates and removes; round-trips through JSON; density scales", () => {
    let a = createEmptyAssembly("t");
    const r1 = addShape(a, "rect", { x: 0, y: 0, width: 100, height: 80 }); a = r1.assembly;
    const r2 = addShape(a, "ellipse", { x: 50, y: 50, width: 100, height: 80 }); a = r2.assembly;
    a = updateShape(a, r1.id, { label: "DMZ", fill: "#3b82f6", strokeStyle: "dashed", fillOpacity: 0.3 });
    a = moveShapes(a, new Map([[r1.id, { x: 12.4, y: 9.6 }]]));
    a = resizeShape(a, r1.id, { width: 20, height: 10 }); // clamped to the minimum
    expect(a.editor.shapes![0]).toMatchObject({ label: "DMZ", x: 12, y: 10, width: 40, height: 30 });
    a = orderShape(a, r1.id, "front");
    expect(a.editor.shapes!.map((s) => s.id)).toEqual([r2.id, r1.id]);
    const d = duplicateShape(a, r1.id)!;
    expect(d.assembly.editor.shapes).toHaveLength(3);
    const parsed = parseAssembly(serializeAssembly(d.assembly));
    expect(parsed.ok && parsed.assembly.editor.shapes).toHaveLength(3);
    const dense = setDensity(d.assembly, "expanded");
    expect(dense.editor.shapes![2]!.width).toBeGreaterThan(d.assembly.editor.shapes![2]!.width);
    expect(removeShapes(d.assembly, [r1.id, r2.id]).editor.shapes).toHaveLength(1);
    expect(removeShapes(removeShapes(d.assembly, [r1.id, r2.id]), [d.id]).editor.shapes).toBeUndefined();
  });
  it("rejects hostile colours and sizes on import", () => {
    let a = createEmptyAssembly("t");
    a = addShape(a, "rect", { x: 0, y: 0, width: 100, height: 80 }).assembly;
    const bad = JSON.parse(serializeAssembly(a));
    bad.editor.shapes[0].fill = "red; background:url(javascript:alert(1))";
    expect(parseAssembly(JSON.stringify(bad)).ok).toBe(false);
    const huge = JSON.parse(serializeAssembly(a));
    huge.editor.shapes[0].width = 9_999_999;
    expect(parseAssembly(JSON.stringify(huge)).ok).toBe(false);
  });
});

describe("connection rules: what a class may connect to", () => {
  it("every role names a class that exists, and a proxy only opens forwarding and reporting connections", () => {
    for (const id of Object.keys(ROLES)) expect(MODULE_CLASSES.some((c) => c.id === id), id).toBe(true);
    for (const c of MODULE_CLASSES.filter((x) => x.role === "proxy")) {
      for (const p of c.ports.filter((x) => x.direction === "output")) expect(PROXY_OUTPUT_TYPES, `${c.id}.${p.id}`).toContain(p.type);
    }
    expect(lookupClass("nginx", "1.0.0")?.role).toBe("proxy");
    expect(lookupClass("nodejs", "1.0.0")?.role).toBe("runtime");
    expect(lookupClass("postgresql", "1.0.0")?.role).toBeUndefined();
  });

  // A design saved before NGINX lost its database output still carries the port on the module.
  const withOldDbPort = (cabled: boolean) => {
    let a = createEmptyAssembly("old");
    const w = addModule(a, lookupClass("nginx", "1.0.0")!, { x: 0, y: 0 }); a = w.assembly;
    const d = addModule(a, pg, { x: 300, y: 0 }); a = d.assembly;
    a = { ...a, spec: { ...a.spec, modules: a.spec.modules.map((m) => (m.id === w.id ? { ...m, ports: [...m.ports, { id: "db", name: "db", direction: "output" as const, type: "postgres" as const, description: "PostgreSQL connection", optional: true, multiplicity: "one" as const }] } : m)) } };
    if (cabled) a = { ...a, spec: { ...a.spec, connections: [{ id: "conn-01", source: { moduleId: w.id, portId: "db" }, target: { moduleId: d.id, portId: "postgres" } }] } };
    return { a, web: w.id };
  };

  it("a database cable from a web server or proxy is a warning that says where the cable belongs", () => {
    const { a, web } = withOldDbPort(true);
    const d = validateAssembly(a, lookup).filter((x) => x.code === "proxy-output");
    expect(d).toEqual([expect.objectContaining({ severity: "warning", moduleId: web, portId: "db", message: expect.stringContaining("only opens a network path"), hint: expect.stringContaining("application behind") })]);
  });

  it("the same output left unplugged is a warning too, and a runtime's database output is fine", () => {
    const { a, web } = withOldDbPort(false);
    expect(validateAssembly(a, lookup).filter((x) => x.code === "proxy-output")).toEqual([expect.objectContaining({ severity: "warning", moduleId: web, portId: "db", message: expect.stringContaining("does nothing") })]);
    let b = createEmptyAssembly("ok");
    const n = addModule(b, app, { x: 0, y: 0 }); b = n.assembly;
    const d = addModule(b, pg, { x: 300, y: 0 }); b = d.assembly;
    const r = connect(b, { moduleId: n.id, portId: "db" }, { moduleId: d.id, portId: "postgres" });
    if ("error" in r) throw new Error(r.error.message);
    expect(validateAssembly(r.assembly, lookup).some((x) => x.code === "proxy-output")).toBe(false);
  });
});
