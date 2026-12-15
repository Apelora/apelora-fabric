// SPDX-License-Identifier: AGPL-3.0-only
import type { AccessList } from "@apelora/api-client";
import { beforeEach, describe, expect, it } from "vitest";

import { sessionMenuItems } from "./menu";
import { useSessions } from "./sessions";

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
