import { describe, expect, it } from "vitest";

import { capacityDemand, capacityFit, formatBytes, runsOn, type FitServer } from "./capacity";
import type { DeployableModule } from "./runtime";

const GIB = 1024 ** 3;
const mod = (module: string, cpu: number, memoryMiB: number, replicas = 1, volumes: number[] = [], architectures: string[] = [], protocol: "simplestreams" | "oci" = "simplestreams"): DeployableModule =>
  ({ module, name: module, replicas, spec: { architectures, source: { protocol } }, resources: { cpu, memoryMiB }, volumes: volumes.map((sizeMiB, i) => ({ name: `v${i}`, sizeMiB, path: `/v${i}` })) }) as unknown as DeployableModule;
const server = (label: string, threads: number, memGiB: number, volGiB: number | null = null, accepts = true, architecture = "x86_64"): FitServer =>
  ({ label, architecture, acceptsModules: accepts, cpuThreads: threads, memoryFreeBytes: memGiB * GIB, volumeFreeBytes: volGiB === null ? null : volGiB * GIB });
const arm = (label: string, threads: number, memGiB: number, volGiB: number | null = null, accepts = true) => server(label, threads, memGiB, volGiB, accepts, "aarch64");

describe("capacity demand", () => {
  it("counts every replica as its own instance and sums volumes", () => {
    const d = capacityDemand([mod("web", 1, 512, 3), mod("db", 2, 2048, 1, [1024, 1024])]);
    expect(d.instances.map((i) => i.name)).toEqual(["web #1", "web #2", "web #3", "db"]);
    expect(d).toMatchObject({ cpu: 5, memoryMiB: 3584, volumeMiB: 2048 });
  });
});

describe("capacity fit", () => {
  const two = [server("a", 4, 4, 50), server("b", 4, 4, 50)];
  it("nothing to run", () => {
    expect(capacityFit(capacityDemand([]), two, { volumePool: true }).verdict).toBe("nothing-to-run");
  });
  it("fits on one server when one has room for everything", () => {
    expect(capacityFit(capacityDemand([mod("web", 1, 1024, 2)]), two, { volumePool: false }).verdict).toBe("one-server");
  });
  it("fits across servers when no single one has room", () => {
    const f = capacityFit(capacityDemand([mod("web", 1, 3072, 2)]), two, { volumePool: false });
    expect(f.verdict).toBe("across-servers");
    expect(f.notes).toEqual([]);
  });
  it("does not fit when memory runs out, saying how much", () => {
    const f = capacityFit(capacityDemand([mod("db", 2, 9 * 1024)]), two, { volumePool: false });
    expect(f.verdict).toBe("does-not-fit");
    expect(f.reasons[0]).toBe("Not enough free memory: the design asks for 9 GiB, 8 GiB is free.");
  });
  it("does not fit when the total fits but no server has room for the largest instance", () => {
    const f = capacityFit(capacityDemand([mod("db", 1, 5 * 1024)]), two, { volumePool: false });
    expect(f.verdict).toBe("does-not-fit");
    expect(f.reasons[0]).toMatch(/^No single server has room left for db/);
  });
  it("an instance cannot have more vCPUs than a server has threads; shared CPU is only a note", () => {
    expect(capacityFit(capacityDemand([mod("big", 8, 512)]), two, { volumePool: false }).reasons[0]).toBe("big asks for 8 vCPU; the largest server has 4 threads.");
    const f = capacityFit(capacityDemand([mod("web", 4, 256, 3)]), two, { volumePool: false });
    expect(f.verdict).toBe("one-server");
    expect(f.notes[0]).toBe("The design asks for 12 vCPU on 8 threads: CPU time is shared.");
  });
  it("volumes need a pool and space in it", () => {
    const d = capacityDemand([mod("db", 1, 512, 1, [60 * 1024])]);
    expect(capacityFit(d, two, { volumePool: false }).reasons[0]).toMatch(/no volume pool/);
    expect(capacityFit(d, two, { volumePool: true }).verdict).toBe("does-not-fit");
    expect(capacityFit(capacityDemand([mod("db", 1, 512, 1, [40 * 1024])]), two, { volumePool: true }).verdict).toBe("one-server");
  });
  it("a shared volume pool is one budget, not one per server", () => {
    const d = capacityDemand([mod("db", 1, 512, 1, [30 * 1024]), mod("files", 1, 512, 1, [30 * 1024])]);
    // Two local 50 GiB pools hold both across the servers; one shared 50 GiB pool (reported by every server) does not.
    expect(capacityFit(d, two, { volumePool: true }).verdict).toBe("across-servers");
    const f = capacityFit(d, two, { volumePool: true, volumePoolShared: true });
    expect(f.verdict).toBe("does-not-fit");
    expect(f.reasons[0]).toBe("Not enough volume space: the design asks for 60 GiB, 50 GiB is free.");
  });
  it("only servers that accept modules count; unreadable ones make it unknown", () => {
    expect(capacityFit(capacityDemand([mod("web", 1, 512)]), [server("a", 4, 4, null, false)], { volumePool: false }).verdict).toBe("does-not-fit");
    const unknown: FitServer = { label: "a", architecture: "x86_64", acceptsModules: true, cpuThreads: null, memoryFreeBytes: null, volumeFreeBytes: null };
    expect(capacityFit(capacityDemand([mod("web", 1, 512)]), [unknown], { volumePool: false }).verdict).toBe("unknown");
  });
  it("notes replicas that would have to share a server", () => {
    const f = capacityFit(capacityDemand([mod("web", 1, 3 * 1024, 3)]), [server("a", 4, 7), server("b", 4, 3)], { volumePool: false });
    expect(f.verdict).toBe("across-servers");
    expect(f.notes).toContain("Some replicas of one module would share a server.");
  });
  it("an instance counts only servers of an architecture it runs on, as the control plane places it", () => {
    expect(runsOn([], "riscv64")).toBe(true);
    expect(runsOn(["x86_64", "aarch64"], "aarch64")).toBe(true);
    expect(runsOn(["aarch64"], "x86_64")).toBe(false);
    expect(capacityDemand([mod("web", 1, 512, 2, [], ["aarch64"])]).instances.map((i) => i.architectures)).toEqual([["aarch64"], ["aarch64"]]);
  });
  it("does not fit when no server runs the architecture a module needs, however much room the others have", () => {
    const f = capacityFit(capacityDemand([mod("web", 1, 512, 2, [], ["aarch64"]), mod("db", 1, 512, 1, [], ["aarch64"]), mod("any", 1, 512)]), [server("a", 16, 64), server("b", 16, 64)], { volumePool: false });
    expect(f.verdict).toBe("does-not-fit");
    expect(f.reasons).toEqual(["No server runs aarch64, which web and db need."]);
  });
  it("says when the servers of that architecture do not take new modules", () => {
    const f = capacityFit(capacityDemand([mod("web", 1, 512, 1, [], ["aarch64"])]), [server("a", 16, 64), arm("b", 4, 8, null, false)], { volumePool: false });
    expect(f.verdict).toBe("does-not-fit");
    expect(f.reasons).toEqual(["No aarch64 server takes new modules right now; web needs one."]);
    const unread: FitServer = { label: "b", architecture: "aarch64", acceptsModules: true, cpuThreads: null, memoryFreeBytes: null, volumeFreeBytes: null };
    expect(capacityFit(capacityDemand([mod("web", 1, 512, 1, [], ["aarch64"])]), [server("a", 16, 64), unread], { volumePool: false }))
      .toEqual({ verdict: "unknown", reasons: ["The aarch64 servers' resources could not be read; web needs one."], notes: [] });
  });
  it("memory, threads and placement count only the servers of the module's architecture", () => {
    const two = [server("a", 16, 64), arm("b", 2, 2)];
    // 3 GiB fits in the cluster's free memory, not in the one arm server's.
    const mem = capacityFit(capacityDemand([mod("web", 1, 1536, 2, [], ["aarch64"])]), two, { volumePool: false });
    expect(mem.verdict).toBe("does-not-fit");
    expect(mem.reasons).toEqual(["Not enough free memory on aarch64 servers: web needs 3 GiB, 2 GiB is free."]);
    const cpu = capacityFit(capacityDemand([mod("web", 4, 512, 1, [], ["aarch64"])]), two, { volumePool: false });
    expect(cpu.reasons).toEqual(["web asks for 4 vCPU; the largest aarch64 server has 2 threads."]);
    // Room on the x86 server for the unrestricted module, on the arm one for the arm module: across servers, never both on one.
    const both = capacityFit(capacityDemand([mod("web", 1, 1024, 1, [], ["aarch64"]), mod("any", 1, 4096)]), two, { volumePool: false });
    expect(both.verdict).toBe("across-servers");
    expect(both.notes).toEqual(["Only 1 of 2 servers runs aarch64, which web needs."]);
    // The module with fewer servers to go to is placed first, so the larger one does not take its only server.
    const tight = capacityFit(capacityDemand([mod("web", 1, 1024, 1, [], ["aarch64"]), mod("any", 1, 2048)]), [arm("b", 2, 2), server("a", 2, 2)], { volumePool: false });
    expect(tight.verdict).toBe("across-servers");
  });
  it("a module that runs on both counts every server; a mixed cluster fits on one server when one has room", () => {
    const f = capacityFit(capacityDemand([mod("web", 1, 1024, 2, [], ["x86_64", "aarch64"])]), [server("a", 4, 1), arm("b", 4, 4)], { volumePool: false });
    expect(f).toEqual({ verdict: "one-server", reasons: [], notes: [] });
  });
  describe("Modules from a container registry (OCI) run only on the architecture of the server Apelora connects to", () => {
    const both = ["x86_64", "aarch64"];
    const oci = (name: string, memoryMiB: number, replicas = 1, architectures = both) => mod(name, 1, memoryMiB, replicas, [], architectures, "oci");
    it("counts only the servers of that architecture, though the module is built for both", () => {
      expect(capacityDemand([oci("web", 512)]).instances[0]!.oci).toBe(true);
      expect(capacityDemand([mod("os", 1, 512)]).instances[0]!.oci).toBe(false);
      // Two replicas of 1 GiB: the aarch64 server has room for both, the x86 one for neither.
      const servers = [server("a", 4, 0.5), arm("b", 4, 4)];
      // Without OCI, or with the arm server as the one Apelora connects to, it fits on b.
      expect(capacityFit(capacityDemand([mod("web", 1, 1024, 2, [], both)]), servers, { volumePool: false, connectedArchitecture: "x86_64" }).verdict).toBe("one-server");
      expect(capacityFit(capacityDemand([oci("web", 1024, 2)]), servers, { volumePool: false, connectedArchitecture: "aarch64" }))
        .toEqual({ verdict: "one-server", reasons: [], notes: ["Only 1 of 2 servers runs aarch64, which web needs.", "Modules from a container registry (OCI) run only on aarch64, the architecture of the server Apelora connects to."] });
      const f = capacityFit(capacityDemand([oci("web", 1024, 2)]), servers, { volumePool: false, connectedArchitecture: "x86_64" });
      expect(f.verdict).toBe("does-not-fit");
      expect(f.reasons).toEqual(["Not enough free memory on x86_64 servers: web needs 2 GiB, 512 MiB is free."]);
      expect(f.notes).toContain("Modules from a container registry (OCI) run only on x86_64, the architecture of the server Apelora connects to.");
    });
    it("other modules still count every server of the architectures they are built for", () => {
      const f = capacityFit(capacityDemand([oci("web", 1024), mod("os", 1, 2048, 1, [], both)]), [server("a", 4, 1), arm("b", 4, 2)], { volumePool: false, connectedArchitecture: "x86_64" });
      expect(f.verdict).toBe("across-servers");
    });
    it("does not fit when the module is not built for that architecture", () => {
      const f = capacityFit(capacityDemand([oci("web", 512, 1, ["aarch64"]), oci("cache", 512, 1, ["aarch64"]), oci("ok", 512)]), [server("a", 4, 8), arm("b", 4, 8)], { volumePool: false, connectedArchitecture: "x86_64" });
      expect(f).toEqual({ verdict: "does-not-fit", reasons: ["web and cache are not built for x86_64, the architecture of the server Apelora connects to, and modules from a container registry (OCI) run only on that one."], notes: [] });
    });
    it("is uncertain, never fits, when that architecture is not known on a mixed cluster", () => {
      const mixed = [server("a", 4, 8), arm("b", 4, 8)];
      for (const connectedArchitecture of [null, undefined]) {
        const f = capacityFit(capacityDemand([oci("web", 512), mod("os", 1, 512)]), mixed, { volumePool: false, connectedArchitecture });
        expect(f).toEqual({ verdict: "unknown", reasons: ["It is not known which architecture the server Apelora connects to runs, and modules from a container registry (OCI) run only on that one: whether web fits is uncertain."], notes: [] });
      }
      // Too big even counting every server: it does not fit, whichever architecture it is.
      const big = capacityFit(capacityDemand([oci("web", 32 * 1024), oci("db", 512)]), mixed, { volumePool: false, connectedArchitecture: null });
      expect(big.verdict).toBe("does-not-fit");
      expect(big.notes).toContain("It is not known which architecture the server Apelora connects to runs, and modules from a container registry (OCI) run only on that one: whether web and db fit is uncertain.");
      // A design without OCI modules does not depend on it.
      expect(capacityFit(capacityDemand([mod("os", 1, 512, 1, [], both)]), mixed, { volumePool: false, connectedArchitecture: null }).verdict).toBe("one-server");
    });
    it("on a cluster of one architecture, that is the one Apelora connects to", () => {
      const f = capacityFit(capacityDemand([oci("web", 1024, 2)]), [server("a", 4, 4), server("b", 4, 4)], { volumePool: false, connectedArchitecture: null });
      expect(f).toEqual({ verdict: "one-server", reasons: [], notes: [] });
      const arm64 = capacityFit(capacityDemand([oci("web", 512, 1, ["x86_64"])]), [arm("a", 4, 4)], { volumePool: false });
      expect(arm64.reasons).toEqual(["web is not built for aarch64, the architecture of the server Apelora connects to, and modules from a container registry (OCI) run only on that one."]);
    });
  });
  it("formats bytes", () => {
    expect(formatBytes(512 * 1024 * 1024)).toBe("512 MiB");
    expect(formatBytes(1.5 * GIB)).toBe("1.5 GiB");
    expect(formatBytes(380 * GIB)).toBe("380 GiB");
  });
});
