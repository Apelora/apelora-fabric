import type { ApplicationDetail, ApplicationInfo, AuditItem, DraftDto, OperationDto, VersionInfo } from "@apelora/api-client";

/**
 * What the Studio shows for an application. The control plane's answer is used as it is; the
 * browser-only backend fills the same shape and says plainly that it cannot know the runtime
 * state (`source: "none"`, status `unknown`).
 */
export type AppView = Omit<ApplicationInfo, "deployment"> & {
  deployment: Omit<ApplicationInfo["deployment"], "source"> & { source: "mock" | "incus" | "none" };
};
export type AppDetailView = Omit<ApplicationDetail, "application"> & { application: AppView };

/** The name people gave a module; its id when the control plane does not say (an older one). */
export const moduleName = (detail: Pick<AppDetailView, "modules">, module: string): string =>
  (detail.modules.find((m) => m.module === module)?.name as string | undefined) ?? module;
export type { AuditItem, DraftDto, OperationDto, VersionInfo };

export type DeploymentStatus = ApplicationInfo["deployment"]["status"];
export type DesignStatus = ApplicationInfo["design"]["status"];
export type OperationKind = OperationDto["kind"];

export interface EnvChoice {
  id: string;
  label: string;
  project: string;
  organization: string;
  kind: string;
}

/**
 * The environment to select when a list of choices arrives: the current one while the list still
 * offers it, else the first. A choice from another backend's list (the browser's `local`) is never
 * kept, so what is shown is what is sent.
 */
export const keepEnvironment = (current: string, choices: EnvChoice[]): string => (choices.some((e) => e.id === current) ? current : choices[0]?.id ?? "");

export interface ListResult {
  items: AppView[];
  observedAt: string;
  stale: boolean;
}

export interface NewApplicationInput {
  name: string;
  description: string;
  icon: string;
  environmentId: string;
  document?: unknown;
}

export type SaveResult = { ok: true; version: number } | { ok: false; conflict: true; currentVersion: number };

/** Error shown to people: a message and whether retrying could help. */
export class AppError extends Error {
  constructor(message: string, readonly code = "error") {
    super(message);
    this.name = "AppError";
  }
}

export interface AppBackend {
  readonly kind: "api" | "local";
  /** What the people looking at the page are told about where the data lives. */
  readonly label: string;
  list(includeArchived?: boolean): Promise<ListResult>;
  get(name: string): Promise<AppDetailView>;
  /** Where this person may create applications. */
  environments(): Promise<EnvChoice[]>;
  create(input: NewApplicationInput): Promise<AppView>;
  update(name: string, patch: { description?: string; icon?: string }): Promise<AppView>;
  getDraft(name: string): Promise<{ version: number; document: unknown; validationErrors: string[] } | null>;
  saveDraft(name: string, document: unknown, baseVersion: number | null): Promise<SaveResult>;
  publish(name: string, label?: string): Promise<VersionInfo>;
  versionDocument(name: string, revision: number): Promise<unknown>;
  /** `target` names the server for a migration; it is ignored for every other action. */
  operate(name: string, action: OperationKind, confirmDisruption: boolean, target?: string): Promise<OperationDto>;
  operation(name: string, id: string): Promise<OperationDto>;
  events(name: string): Promise<AuditItem[]>;
  archive(name: string, archived: boolean): Promise<void>;
}

export const RUNTIME_LABEL: Record<DeploymentStatus, string> = {
  "not-deployed": "Not deployed",
  starting: "Starting",
  running: "Running",
  degraded: "Degraded",
  stopping: "Stopping",
  migrating: "Migrating",
  updating: "Updating",
  stopped: "Stopped",
  failed: "Failed",
  unknown: "Unknown",
};
export const DESIGN_LABEL: Record<DesignStatus, string> = { draft: "Draft", validated: "Validated", published: "Published" };

/** Statuses that need someone's attention. */
export const NEEDS_ATTENTION: ReadonlySet<DeploymentStatus> = new Set(["degraded", "failed"]);

/** "2/2 healthy", "Not running" … — one line a row or card can show. */
/** An image that runs, and what its registry says about its tag. */
export type ImageStatus = ApplicationInfo["deployment"]["images"][number];

/** Whether anything that runs has a newer build at its registry. */
export const hasNewerImage = (a: AppView): boolean => a.deployment.images.some((i) => i.state === "newer");

export function healthLine(a: AppView): string {
  const d = a.deployment;
  if (d.status === "not-deployed") return "Not deployed";
  if (d.status === "unknown") return "Unknown";
  if (d.status === "stopped") return "Not running";
  return replicaLine(a) ?? "—";
}

/** What happened, in words, for the application's own events; the key stays for a tooltip. */
const EVENT_LABEL: Record<string, string> = {
  "application.create": "Created",
  "application.update": "Details changed",
  "application.archive": "Archived",
  "application.restore": "Restored from the archive",
  "application.delete": "Deleted",
  "application.draft.save": "Draft saved",
  "application.version.publish": "Version published",
  "application.deploy.requested": "Deployment requested",
  "application.deploy": "Deployed",
  "application.start.requested": "Start requested",
  "application.restart.requested": "Restart requested",
  "application.shutdown.requested": "Shut down requested",
  "application.stop.requested": "Stop requested",
  "application.migrate.requested": "Migration requested",
  "file.request": "File copy requested",
  "file.copy": "File copied",
  "file.denied": "File copy refused",
};
const OUTCOME_LABEL: Record<string, string> = { success: "Succeeded", denied: "Denied", failed: "Failed" };

/** "application.volume.grow" reads "Volume grow" where no better words are known. */
export function eventLabel(action: string): string {
  const known = EVENT_LABEL[action];
  if (known) return known;
  const s = action.replace(/^application\./, "").replace(/[._-]+/g, " ").trim();
  return s.charAt(0).toUpperCase() + s.slice(1);
}
export const outcomeLabel = (outcome: string): string => OUTCOME_LABEL[outcome] ?? outcome;

/**
 * An environment by its name, with its kind only where that adds something: "Default", not
 * "Default (other)"; "production", not "production (production)"; "Live (production)".
 */
export function environmentLabel(e: { name: string; kind: string }): string {
  return e.kind === "other" || e.kind.toLowerCase() === e.name.toLowerCase() ? e.name : `${e.name} (${e.kind})`;
}

/** "2/3 healthy" while replicas are wanted and the state is known; null where it would only repeat the status. */
export function replicaLine(a: AppView): string | null {
  const d = a.deployment;
  if (d.status === "not-deployed" || d.status === "unknown" || d.status === "stopped" || d.replicas.desired === 0) return null;
  return `${d.replicas.healthy}/${d.replicas.desired} healthy`;
}
