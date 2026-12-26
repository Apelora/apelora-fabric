import { useEffect, useMemo, useState } from "react";

import { createEmptyAssembly, type ApplicationAssembly } from "@apelora/assembly-model";

import { useBackend } from "../../features/applications/backend";
import { useLive } from "../../features/deploy/live";
import type { DesignerBinding } from "../../features/applications/draftSync";
import { assemblyFromDocument } from "../../features/applications/document";
import { useAppDetail } from "../../features/applications/hooks";
import { useLifecycle } from "../../features/applications/lifecycle";
import type { AppDetailView, AppBackend } from "../../features/applications/model";
import { APP_TABS, APP_TAB_LABEL, onLinkClick, paths, type AppTab } from "../../features/router";
import { EditorApp } from "../../EditorApp";
import { AppShell } from "./AppShell";
import { deployReason, designReason } from "./DeployAction";
import { DeployVersionDialog } from "./DeployVersionDialog";
import { DesignerAppMenu } from "./DesignerAppMenu";
import { ApplicationActions } from "./ApplicationActions";
import { PublishDialog } from "./PublishDialog";
import { SessionHost } from "../sessions/SessionHost";
import { AppIcon, DesignBadge, Empty, ErrorState, PageShell, RuntimeBadge, Skeleton } from "./common";
import { Deployments } from "./tabs/Deployments";
import { Monitoring } from "./tabs/Monitoring";
import { Overview } from "./tabs/Overview";
import { Settings } from "./tabs/Settings";
import { Versions } from "./tabs/Versions";


type DraftLoad = { kind: "loading" } | { kind: "error"; message: string } | { kind: "ready"; assembly: ApplicationAssembly; version: number };

/** Loads what the Designer opens: the draft; else the latest version; else a blank canvas. Invalid documents are never replaced silently. */
async function loadForDesigner(backend: AppBackend, name: string, latest: number | null | undefined): Promise<DraftLoad> {
  const draft = await backend.getDraft(name);
  let doc: unknown;
  let version = 0;
  if (draft) { doc = draft.document; version = draft.version; }
  else if (latest) doc = await backend.versionDocument(name, latest);
  else return { kind: "ready", assembly: createEmptyAssembly(name), version: 0 };
  const r = assemblyFromDocument(doc);
  if (!r.ok) return { kind: "error", message: `The saved document cannot be opened: ${r.errors.slice(0, 3).join("; ")}` };
  return { kind: "ready", assembly: r.assembly, version };
}

function DesignerTab({ detail, onChanged }: { detail: AppDetailView; onChanged: () => void }) {
  const backend = useBackend((s) => s.backend);
  const name = detail.application.name;
  const latest = detail.application.latestRevision;
  const [load, setLoad] = useState<DraftLoad>({ kind: "loading" });
  const [publishing, setPublishing] = useState(false);
  const [attempt, setAttempt] = useState(0);
  // A deployed application's canvas shows what runs, however it was opened (not only right after deploying here).
  const project = detail.application.environment?.incusProject ?? detail.application.project.slug;
  const deployed = backend.kind === "api" && detail.application.deployment.deployedVersion != null;
  useEffect(() => {
    if (!deployed) return;
    useLive.getState().watch(name, project);
    return () => useLive.getState().stop();
  }, [deployed, name, project]);
  useEffect(() => {
    let live = true;
    setLoad({ kind: "loading" });
    loadForDesigner(backend, name, latest).then((r) => { if (live) setLoad(r); }, (e: unknown) => { if (live) setLoad({ kind: "error", message: e instanceof Error ? e.message : String(e) }); });
    return () => { live = false; };
    // The document is loaded once per application and backend; later status refreshes must not replace what is being edited.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [backend, name, attempt]);
  const binding = useMemo<DesignerBinding | undefined>(
    () => (load.kind === "ready" ? { name, backend, baseVersion: load.version, projectLabel: detail.application.project.name, onPublish: () => setPublishing(true), readOnlyReason: designReason(detail.application) } : undefined),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [load, name, backend],
  );
  if (load.kind === "loading") return <div className="p-6" data-testid="designer-loading"><Skeleton rows={2} /></div>;
  if (load.kind === "error") {
    return (
      <div className="mx-auto max-w-xl p-6">
        <ErrorState message={load.message} onRetry={() => setAttempt((n) => n + 1)} />
        <a href={paths.application(name)} onClick={onLinkClick} className="btn btn-sm mt-3">Back to the application</a>
      </div>
    );
  }
  return (
    <>
      <EditorApp key={`${name}:${attempt}`} initial={load.assembly} binding={binding} appControls={<DesignerAppMenu app={detail.application} />} />
      {publishing && <PublishDialog name={name} onClose={() => setPublishing(false)} onDone={onChanged} />}
    </>
  );
}

function Workspace({ app: name, tab }: { app: string; tab: AppTab }) {
  const [detail, reload] = useAppDetail(name);
  const backend = useBackend((s) => s.backend);
  const bump = useLifecycle((s) => s.bump);
  const [publishing, setPublishing] = useState(false);
  const [deploy, setDeploy] = useState<{ version?: number } | null>(null);
  useEffect(() => { if (bump) reload(); }, [bump]); // eslint-disable-line react-hooks/exhaustive-deps

  if (detail.kind === "loading") return <PageShell><Skeleton rows={3} /></PageShell>;
  if (detail.kind === "error") {
    const missing = /does not exist|not found|404/i.test(detail.message);
    return (
      <PageShell>
        {missing ? <Empty title="Application not found" action={<a href={paths.applications()} onClick={onLinkClick} className="btn btn-sm btn-primary">Back to applications</a>}>There is no application called “{name}”, or you do not have access to it.</Empty> : <ErrorState message={detail.message} onRetry={reload} />}
      </PageShell>
    );
  }
  const d = detail.data;
  const a = d.application;
  // Nothing published is said where the versions are listed, so it is not repeated as a reason here.
  const cannotDeploy = deployReason({ ...a, latestRevision: a.latestRevision ?? 0 }, backend.kind);
  const cannotPublish = designReason(a);

  if (tab === "designer") return <div className="h-screen" data-testid="designer-tab"><DesignerTab detail={d} onChanged={reload} /></div>;

  return (
    <PageShell data-testid="application-workspace" data-app={a.name}>
      <nav className="text-xs text-base-content/70" aria-label="Breadcrumb"><a href={paths.applications()} onClick={onLinkClick} className="inline-flex min-h-6 items-center hover:underline">Applications</a> / <span className="text-base-content">{a.name}</span></nav>
      <header className="flex flex-wrap items-center gap-3">
        <AppIcon icon={a.icon} size={44} />
        <div className="min-w-56 flex-1">
          <h1 className="truncate text-xl font-semibold" data-testid="workspace-name">{a.name}</h1>
          <p className="truncate text-xs text-base-content/60">{a.description || "No description"}</p>
        </div>
        {/* The Overview shows both in its cards, with what they mean; the other pages show them here. */}
        {tab !== "overview" && <div className="flex items-center gap-2"><DesignBadge app={a} /><RuntimeBadge app={a} /></div>}
        <ApplicationActions app={a} size="sm" />
      </header>
      {a.archived && <div role="status" className="rounded-box border border-warning/50 bg-warning/10 px-3 py-2 text-xs" data-testid="archived-banner">This application is archived. Restore it in Settings to use it again.</div>}
      {/* Each section has its own address, so these are links in a navigation, not a tab widget. */}
      <nav className="tabs tabs-border border-b border-base-300" aria-label="Application sections">
        {APP_TABS.map((t) => (
          <a key={t} href={paths.application(a.name, t)} onClick={onLinkClick} className={`tab ${t === tab ? "tab-active text-base-content" : "text-base-content/80"}`} aria-current={t === tab ? "page" : undefined} data-testid={`tab-${t}`}>{APP_TAB_LABEL[t]}</a>
        ))}
      </nav>
      {tab === "overview" && <Overview detail={d} onPublish={() => setPublishing(true)} publishReason={cannotPublish} />}
      {tab === "deployments" && <Deployments detail={d} onDeploy={(version) => setDeploy({ version })} canDeploy={!cannotDeploy} deployReason={cannotDeploy} />}
      {tab === "monitoring" && <Monitoring detail={d} />}
      {tab === "versions" && <Versions detail={d} onPublish={() => setPublishing(true)} onDeploy={(version) => setDeploy({ version })} canDeploy={!cannotDeploy} deployReason={cannotDeploy} publishReason={cannotPublish} />}
      {tab === "settings" && <Settings app={a} onChanged={reload} />}
      {publishing && <PublishDialog name={a.name} onClose={() => setPublishing(false)} onDone={reload} />}
      {deploy && <DeployVersionDialog app={a} versions={d.versions} initial={deploy.version} onClose={() => setDeploy(null)} onDone={reload} />}
    </PageShell>
  );
}

/** One application's own workspace. The Designer is the full-screen editor; every other tab sits inside the Applications shell. */
export function ApplicationRoute({ app, tab }: { app: string; tab: AppTab }) {
  return (
    <AppShell route={{ name: "application", app, tab }} bare={tab === "designer"}>
      <Workspace app={app} tab={tab} />
      <SessionHost app={app} />
    </AppShell>
  );
}
