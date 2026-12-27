// SPDX-License-Identifier: AGPL-3.0-only
import type { AccessList } from "@apelora/api-client";
import { beforeEach, describe, expect, it } from "vitest";

import { sessionMenuItems } from "./menu";
import { fileSize, pathProblem, useSessions } from "./sessions";

const windows: AccessList = {
  observed: true,
  provider: "mock",
  idleSecs: 900,
  maxSecs: 3600,
  items: [{
    instance: "shop-win-01", module: "win-01", guestOs: "windows", status: "Running",
    kinds: [
      { kind: "powershell", allowed: true, approvalRequired: false },
      { kind: "rdp", allowed: true, approvalRequired: false },
    ],
  }],
} as AccessList;

describe("session menu", () => {
  beforeEach(() => useSessions.setState({ app: "shop", access: windows, target: null }));

  it("offers PowerShell here and sends a permitted remote desktop to the Fabric Console", () => {
    const [ps, rdp] = sessionMenuItems("win-01");
    expect(ps).toMatchObject({ label: "Open PowerShell…", hint: "shop-win-01", disabled: false });
    expect(rdp).toMatchObject({ disabled: true, hint: "shop-win-01 · Open the desktop tunnel from the Fabric Console." });
  });

  it("offers no sessions without observation and no action for stopped instances", () => {
    useSessions.setState({ access: { ...windows, observed: false } });
    expect(sessionMenuItems("win-01")).toEqual([]);
    useSessions.setState({ access: { ...windows, items: [{ ...windows.items[0]!, status: "Stopped" }] } });
    const [ps] = sessionMenuItems("win-01");
    expect(ps).toMatchObject({ disabled: true, hint: "shop-win-01 · The instance is not running." });
    expect(ps?.run).toBeUndefined();
  });

  it("offers a file copy where a terminal may be opened", () => {
    const linux = { instance: "shop-web-01", module: "web-01", guestOs: "linux", status: "Running", kinds: [{ kind: "terminal", allowed: true, approvalRequired: true }] } as AccessList["items"][number];
    const show = (items: AccessList["items"], fileMaxBytes = 1024) => { useSessions.setState({ access: { ...windows, items, fileMaxBytes } }); return sessionMenuItems("web-01"); };
    const copy = show([linux])[1];
    expect(copy).toMatchObject({ label: "Copy a file…", hint: "shop-web-01 · needs approval", disabled: false });
    copy?.run?.();
    expect(useSessions.getState().files).toEqual({ app: "shop", instance: "shop-web-01", kind: "terminal", approvalRequired: true, maxBytes: 1024, mock: true });
    const root = { kind: "root-terminal", allowed: true, approvalRequired: true } as const;
    const [, asRoot, both] = show([{ ...linux, kinds: [...linux.kinds, root] }]);
    expect(asRoot).toMatchObject({ label: "Open terminal as root…", disabled: false });
    both?.run?.();
    expect(useSessions.getState().files).toMatchObject({ kind: "terminal", root: { approvalRequired: true } });
    const stopped = show([{ ...linux, status: "Stopped" }])[1];
    expect(stopped).toMatchObject({ disabled: true, hint: "shop-web-01 · The instance is not running." });
    expect(stopped?.run).toBeUndefined();
    expect(show([linux, { ...linux, instance: "shop-web-02" }])[1]?.children).toHaveLength(2);
    // Turned off, a control plane from before it could (no such field), and a Windows module.
    expect(show([linux], 0)).toHaveLength(1);
    expect(show([linux], null as unknown as number)).toHaveLength(1);
    useSessions.setState({ access: windows });
    expect(sessionMenuItems("win-01").some((i) => i.label.startsWith("Copy"))).toBe(false);
  });

  it("names what is wrong with a path", () => {
    expect(["", "tmp/a", "/tmp/", "/tmp/a"].map((p) => pathProblem(p) === null)).toEqual([false, false, false, true]);
    expect([1, 812, 12_000, 64 * 1024 ** 2].map(fileSize)).toEqual(["1 byte", "812 bytes", "12 KiB", "64 MiB"]);
  });

  it("lists only replicas that offer each kind and never runs a disabled choice", () => {
    const win = windows.items[0]!;
    useSessions.setState({ access: { ...windows, items: [win, {
      ...win, instance: "shop-win-02", kinds: [{ kind: "powershell", allowed: false, approvalRequired: false, reason: "Stopped" }],
    }] } });
    const [ps, desktop] = sessionMenuItems("win-01");
    expect(ps?.children).toHaveLength(2);
    expect(ps?.children?.[1]?.run).toBeUndefined();
    expect(desktop?.hint).toContain(win.instance);
    expect(desktop?.disabled).toBe(true);
    ps?.children?.[0]?.run?.();
    expect(useSessions.getState().target).toMatchObject({ instance: win.instance, kind: "powershell" });
  });

  it("keeps the control plane's reason when a remote desktop is not available at all", () => {
    useSessions.setState({
      access: { ...windows, items: [{ ...windows.items[0]!, kinds: [{ kind: "rdp", allowed: false, reason: "the remote desktop gateway is not set up on this control plane", approvalRequired: false }] }] },
    });
    expect(sessionMenuItems("win-01")[0]).toMatchObject({ disabled: true, hint: "shop-win-01 · the remote desktop gateway is not set up on this control plane" });
  });
});
