import { ApiRequestError, type AccessList, type CopiedFile, type InstanceAccess, type KindAccess, type SessionTicket } from "@apelora/api-client";
import { KIND_ACTION as actions, KIND_LABEL, ROOT_HINT, approvalTarget, endedBecause, openSocket, permissionOf } from "@apelora/terminal";
import { formatBytes } from "@apelora/assembly-model";
import { create } from "zustand";

import { repeatWhileVisible } from "../../repeat";
import { client, messageOf } from "../deploy/api";

export type Kind = KindAccess["kind"];

// The protocol (labels, socket, reasons) is shared with the Fabric Console.
export { KIND_LABEL, ROOT_HINT, endedBecause, openSocket };
export const KIND_ACTION = { ...actions, rdp: KIND_LABEL.rdp };

/** One instance of an application, and what an approval for it has to allow. */
export interface Place {
  app: string;
  instance: string;
  kind: Kind;
}

/** What the person chose to open, and what the dialog needs to know about it. */
export interface Target extends Place {
  module: string;
  approvalRequired: boolean;
}

/** The instance to copy files into or out of. A copy has the rights of a terminal, so `kind` is one. */
export interface FileTarget extends Place {
  kind: "terminal" | "root-terminal";
  approvalRequired: boolean;
  /** The person may also copy as root; `approvalRequired` is for that. */
  root?: { approvalRequired: boolean };
  /** The most bytes the control plane copies. */
  maxBytes: number;
  mock: boolean;
}

interface SessionsState {
  app: string | null;
  access: AccessList | null;
  error: string | null;
  target: Target | null;
  files: FileTarget | null;
  /** Follows the application on screen; `null` stops. Only a control plane can offer sessions. */
  watch: (app: string | null) => void;
  refresh: () => Promise<void>;
  open: (t: Target) => void;
  openFiles: (t: FileTarget) => void;
  close: () => void;
}

const REFRESH_MS = 15_000;
let stopAsking: (() => void) | undefined;

export const useSessions = create<SessionsState>((set, get) => ({
  app: null,
  access: null,
  error: null,
  target: null,
  files: null,
  watch: (app) => {
    stopAsking?.();
    stopAsking = undefined;
    set({ app, access: null, error: null, target: null, files: null });
    if (!app) return;
    void get().refresh();
    stopAsking = repeatWhileVisible(() => get().refresh(), REFRESH_MS);
  },
  refresh: async () => {
    const app = get().app;
    if (!app) return;
    try {
      const access = await client.request("application_access", { params: { name: app } });
      if (get().app === app) set({ access, error: null });
    } catch (e) {
      if (get().app === app) set({ access: null, error: messageOf(e) });
    }
  },
  open: (target) => set({ target, files: null }),
  openFiles: (files) => set({ files, target: null }),
  close: () => set({ target: null, files: null }),
}));

/** The instances of one module (its replicas) that offer sessions, in name order. */
export const instancesOf = (access: AccessList | null, module: string): InstanceAccess[] =>
  (access?.items ?? []).filter((i) => i.module === module);

export const kindOf = (i: InstanceAccess, kind: Kind): KindAccess | undefined => i.kinds.find((k) => k.kind === kind);

/** The broker decides access. Desktop sessions need the Console’s handover, never xterm. */
export function unavailableReason(i: InstanceAccess, k: KindAccess): string | undefined {
  if (!k.allowed) return k.reason || "Not available";
  if (i.status !== "Running") return "The instance is not running.";
  if (k.kind === "rdp") return "Open the desktop tunnel from the Fabric Console.";
  return undefined;
}

/**
 * Copying files into or out of an instance: whoever may open a terminal there may do it. Null
 * where it is not offered at all: a Windows module, or copying is turned off.
 */
export function filesOf(app: string, access: AccessList, i: InstanceAccess): { target: FileTarget; reason?: string } | null {
  const k = kindOf(i, "terminal");
  if (!k || !(access.fileMaxBytes > 0)) return null;
  const reason = unavailableReason(i, k);
  const root = kindOf(i, "root-terminal");
  return {
    target: { app, instance: i.instance, kind: "terminal", approvalRequired: k.approvalRequired, maxBytes: access.fileMaxBytes, mock: access.provider === "mock", ...(root?.allowed ? { root: { approvalRequired: root.approvalRequired } } : {}) },
    ...(reason ? { reason } : {}),
  };
}

/** A file's size in words: "812 bytes", "12 KiB", "64 MiB". */
export const fileSize = (bytes: number): string =>
  bytes < 1024 ? `${bytes} ${bytes === 1 ? "byte" : "bytes"}` : bytes < 1024 ** 2 ? `${Math.round(bytes / 1024)} KiB` : formatBytes(bytes);

/** The last part of a path: the name a downloaded file gets. */
export const fileName = (path: string): string => path.slice(path.lastIndexOf("/") + 1);

/** Why `path` cannot be the path of a file in a module, in words, or null. The control plane decides. */
export function pathProblem(path: string): string | null {
  if (!path) return "Enter the path of the file in the module.";
  if (!path.startsWith("/")) return "Start the path with /, such as /tmp/settings.conf.";
  if (path.endsWith("/")) return "Add the file's name to the end of the path.";
  return null;
}

const at = (t: Place) => ({ name: t.app, instance: t.instance });
const asRoot = (t: Place) => t.kind === "root-terminal" || undefined;

export const copyIn = (t: Place, path: string, file: Blob, replace: boolean, approvalId?: string, signal?: AbortSignal): Promise<CopiedFile> =>
  client.request("copy_file_in", { params: at(t), query: { path, replace: replace || undefined, asRoot: asRoot(t) }, body: file, approvalId, signal });

export const copyOut = (t: Place, path: string, approvalId?: string, signal?: AbortSignal): Promise<Blob> =>
  client.request("copy_file_out", { params: at(t), query: { path, asRoot: asRoot(t) }, approvalId, signal });

export interface Opened {
  ticket: SessionTicket;
}

/** Asks the control plane for a single-use ticket. `approvalId` is the approval production needs. */
export async function openSession(t: Target, size: { cols: number; rows: number }, approvalId?: string): Promise<SessionTicket> {
  return client.request("open_remote_session", { params: { name: t.app, instance: t.instance }, body: { kind: t.kind, cols: size.cols, rows: size.rows }, approvalId: approvalId || undefined });
}

/** Asks another person to approve a session in this instance, or a file copy. Returns the approval id. */
export async function requestApproval(t: Place, reason: string): Promise<string> {
  const a = await client.request("request_approval", { body: { action: permissionOf(t.kind), target: approvalTarget(t.app, t.instance), reason } });
  return a.id;
}

export { ApiRequestError };
