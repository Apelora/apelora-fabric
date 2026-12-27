import { useCallback, useEffect, useRef, useState } from "react";

import { ApiRequestError, completeOidcSignIn, type ClusterResponse, type Health, type Permission, type WhoAmI } from "@apelora/api-client";
import { plural } from "@apelora/assembly-model";

import { DocsLink, MOCK_LABEL, MockData, Section, SectionHeader, StatusRow, TableFrame } from "./components/ui";
import { DOCS } from "./lib/docs";
import { client, messageOf, readToken, useLoad, whenSessionEnds, writeToken, type Load } from "./lib/api";
import { useMedia } from "./lib/media";
import { AdministrationView } from "./views/Administration";
import { AlertsAtAGlance, AlertsView } from "./views/Alerts";
import { ApplicationsView } from "./views/Applications";
import { AuditView } from "./views/Audit";
import { HealthView } from "./views/Health";
import { InstancesView } from "./views/Instances";
import { NetworksView } from "./views/Networks";
import { OperationsView } from "./views/Operations";
import { ServersView, isServerTab, type ServerTab } from "./views/servers/Servers";
import { UserMenu } from "./views/Account";
import { SecondFactorNeeded } from "./views/SecondFactor";
import { SetPasswordPage, setupTokenFromHash } from "./views/SetPassword";
import { SignInPage, type SignInReason } from "./views/SignIn";
import { ApprovalsWaiting, FirstSteps, YourAccess, setsUp, useApprovalsWaiting } from "./views/Overview";
import { StorageView } from "./views/Storage";
import { IdentityPage } from "./views/identity";
import { IDENTITY_PAGES, isIdentityPage, type IdentityPageId } from "./views/identity/pages";
import { holds } from "./lib/identity";
import { detailView, instanceRoute, jobRoute } from "./lib/routes";
import { InstanceDetailView } from "./views/InstanceDetail";
import { JobDetailView } from "./views/JobDetail";
import { AccountPage } from "./views/credentials";
import { ACCOUNT_PAGES, isAccountPage, type AccountPageId } from "./views/credentials/pages";

type ApiState = { kind: "checking" } | { kind: "up"; health: Health } | { kind: "down" };

/** Views, in navigation order; `group` puts a view under a heading. A view whose permission the caller lacks is not offered. */
const VIEWS = [
  { id: "overview", label: "Overview" },
  { id: "health", label: "Health", needs: "read-inventory" as Permission },
  { id: "servers", label: "Servers", needs: "read-inventory" as Permission },
  { id: "applications", label: "Applications", group: "Workloads" },
  // Every instance of the cluster. One instance's page is open to the people of its application (see `current`).
  { id: "instances", label: "Instances", group: "Workloads", needs: "read-inventory" as Permission },
  { id: "operations", label: "Operations", group: "Workloads" },
  // Networks and Storage check each section themselves: an application's viewers see its own.
  { id: "networks", label: "Networks" },
  { id: "storage", label: "Storage" },
  { id: "alerts", label: "Alerts", needs: "read-inventory" as Permission },
  // Identity & Access pages come here (their own group, see navSections).
  { id: "audit", label: "Audit log", needs: "read-audit" as Permission },
  { id: "administration", label: "Administration" },
] as const;
type CoreViewId = (typeof VIEWS)[number]["id"];
type ViewId = CoreViewId | IdentityPageId | AccountPageId;
/** Views with one section use that section's header as their page title; Identity & Access pages carry their own. */
const SINGLE_SECTION = new Set<ViewId>(["applications", "instances", "operations", "alerts", "audit", ...IDENTITY_PAGES.map((p) => p.id), ...ACCOUNT_PAGES.map((p) => p.id)]);
/** Whoever may not see the cluster finds only the licence notices under Administration. */
const seesPlatform = (me: WhoAmI | null) => !me || me.permissions.includes("read-inventory") || me.permissions.includes("manage-tokens");
const labelOf = (id: ViewId, me: WhoAmI | null) => id === "administration" && !seesPlatform(me) ? "Licence notices" : VIEWS.find((v) => v.id === id)?.label ?? IDENTITY_PAGES.find((p) => p.id === id)?.label ?? ACCOUNT_PAGES.find((p) => p.id === id)?.label;

/** Addresses from before the navigation was regrouped, and where they live now. */
const MOVED: Record<string, string> = {
  membership: "servers/machines",
  preflight: "servers/preflight",
  infrastructure: "networks",
  // The certificate list moved from a Servers tab to Administration → System.
  "servers/certificates": "administration",
};

/** The view, the Servers tab, and the whole address (detail pages under a view read it). */
type Route = { view: ViewId; tab: ServerTab; hash: string };

/** The view (and Servers tab) the address names; an old address is rewritten in place first. */
const routeFromHash = (): Route => {
  let path = window.location.hash.replace(/^#\/?/, "");
  const moved = MOVED[path.replace(/\?.*$/, "")] ?? MOVED[path.split("/")[0] ?? ""];
  if (moved) {
    path = moved;
    window.history.replaceState(null, "", `${window.location.pathname}${window.location.search}#/${moved}`);
  }
  const hash = window.location.hash;
  // Detail pages under a view (`#/instances/{project}/{name}`, `#/operations/{id}`).
  const detail = detailView(hash);
  if (detail) return { view: detail, tab: "members", hash };
  // A view may keep its filters after `?` (Audit).
  path = path.replace(/\?.*$/, "");
  // Identity & Access pages carry their own slash (`identity/users`).
  if (isIdentityPage(path) || isAccountPage(path)) return { view: path, tab: "members", hash };
  const [id, sub] = path.split("/");
  const tab: ServerTab = isServerTab(sub) ? sub : "members";
  return { view: (VIEWS.find((v) => v.id === id)?.id ?? "overview") as ViewId, tab, hash };
};

/** The navigation's element ids: the drawer's toggle and the `nav` the Menu button controls. */
const NAV_ID = "console-nav";
const NAV_TOGGLE = "console-nav-toggle";
/** From `md` the navigation is a sidebar; below it, a drawer behind the Menu button. */
const SIDEBAR = "(min-width: 48rem)";

type NavView = { id: ViewId; label: string; group?: string };
const IDENTITY_GROUP = "Identity & Access";
/** Consecutive views of one group share a heading; Identity & Access comes before Audit and Administration. */
function navSections(views: readonly NavView[], identity: readonly NavView[]) {
  const out: { group?: string; items: NavView[] }[] = [];
  let placed = identity.length === 0;
  for (const v of views) {
    if (!placed && (v.id === "audit" || v.id === "administration")) {
      out.push({ group: IDENTITY_GROUP, items: [...identity] });
      placed = true;
    }
    const last = out[out.length - 1];
    if (last && last.group === v.group) last.items.push(v);
    else out.push({ group: v.group, items: [v] });
  }
  if (!placed) out.push({ group: IDENTITY_GROUP, items: [...identity] });
  return out;
}

/** The cluster members. Also reports what it loaded: the Incus version, or why Incus cannot be reached (signed-in detail the public health check does not give). */
function Members({ onAuth, onLoad }: { onAuth: (m: string) => void; onLoad: (state: Load<ClusterResponse>) => void }) {
  const [cluster, reload] = useLoad<ClusterResponse>(() => client.get("cluster"), onAuth);
  useEffect(() => onLoad(cluster), [cluster, onLoad]);
  return (
    <Section title="Cluster members" state={cluster} testId="members" onRetry={reload}>
      {(c) => (
        <>
          <SectionHeader title="Cluster members" count={c.members.length} source={c.source} />
          {c.members.length === 0 ? (
            <p className="text-sm text-base-content/70">{c.server.clustered ? "The cluster reports no members." : "This Incus server is not clustered."}</p>
          ) : (
            <TableFrame>
              <thead><tr><th>Member</th><th>Status</th><th>Roles</th><th>Failure domain</th><th>Architecture</th></tr></thead>
              <tbody>
                {c.members.map((m) => (
                  <tr key={m.name} data-testid="member-row">
                    <td className="font-medium">{m.name}</td>
                    <td title={m.message}><span className={`status ${m.status === "Online" ? "status-success" : "status-error"} mr-2`} aria-hidden="true" />{m.status}</td>
                    <td>{m.roles.join(", ") || "—"}</td>
                    <td>{m.failureDomain || "—"}</td>
                    <td>{m.architecture}</td>
                  </tr>
                ))}
              </tbody>
            </TableFrame>
          )}
        </>
      )}
    </Section>
  );
}

// A provider's code can be exchanged once; effects may run twice (StrictMode), so the page load
// shares one exchange.
let oidcReturn: ReturnType<typeof completeOidcSignIn> | null = null;
const finishOidcSignIn = () => (oidcReturn ??= completeOidcSignIn(new URL(window.location.href)));

export function App() {
  const [api, setApi] = useState<ApiState>({ kind: "checking" });
  const [authNeeded, setAuthNeeded] = useState<SignInReason | null>(null);
  // A token was just typed in: a 401 now means it was not accepted.
  const submitted = useRef(false);
  // The identity provider sent the browser back with an error: show it on the sign-in page.
  const providerError = useRef<string | null>(null);
  // The token in hand came from the identity provider just now: a refusal is not "session ended".
  const fromProvider = useRef(false);
  const [me, setMe] = useState<WhoAmI | null>(null);
  /** The server did not say who this is, for another reason than a refused sign-in: nothing is hidden then, and the server refuses what it must. */
  const [unknownCaller, setUnknownCaller] = useState(false);
  const [route, setRoute] = useState<Route>(routeFromHash);
  const view = route.view;
  // `#/set-password?token=…`: a person choosing their password from a setup link.
  const [setupToken, setSetupToken] = useState(() => setupTokenFromHash(window.location.hash));
  const [attempt, setAttempt] = useState(0);
  // What the cluster request said (signed in): the running Incus version or the reason it is unreachable.
  const [clusterLoad, setClusterLoad] = useState<Load<ClusterResponse> | null>(null);
  // Phones: the navigation drawer. While it is open the rest of the page is inert.
  const sidebar = useMedia(SIDEBAR);
  const [navOpen, setNavOpen] = useState(false);
  const drawer = navOpen && !sidebar;
  const menuButton = useRef<HTMLButtonElement>(null);
  const navRef = useRef<HTMLElement>(null);
  const mainRef = useRef<HTMLElement>(null);
  // Where focus goes once the drawer has closed: the Menu button, or the page that was chosen.
  const focusAfter = useRef<"menu" | "main" | null>(null);
  const closeNav = useCallback((to: "menu" | "main") => { focusAfter.current = to; setNavOpen(false); }, []);
  useEffect(() => { if (sidebar) setNavOpen(false); }, [sidebar]);
  useEffect(() => {
    if (drawer) return;
    const to = focusAfter.current;
    focusAfter.current = null;
    if (to) (to === "main" ? mainRef.current : menuButton.current)?.focus();
  }, [drawer]);
  useEffect(() => {
    const nav = navRef.current;
    if (!drawer || !nav) return;
    // Focus starts on the page being shown. The drawer fades in through `visibility`, and a hidden
    // link cannot take focus: try again on the next frames until it does.
    const target = nav.querySelector<HTMLElement>("[aria-current=page]") ?? nav.querySelector<HTMLElement>("a[href]");
    let frames = 30;
    let raf = 0;
    const focus = () => {
      target?.focus();
      if (target && document.activeElement !== target && frames-- > 0) raf = requestAnimationFrame(focus);
    };
    focus();
    // Escape closes; Tab and Shift+Tab go round the drawer's own controls.
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") { e.preventDefault(); closeNav("menu"); return; }
      if (e.key !== "Tab") return;
      const items = [...nav.querySelectorAll<HTMLElement>("a[href], button:not([disabled])")];
      const first = items[0];
      const last = items[items.length - 1];
      const inside = nav.contains(document.activeElement);
      if (e.shiftKey && (document.activeElement === first || !inside)) { e.preventDefault(); last?.focus(); }
      else if (!e.shiftKey && (document.activeElement === last || !inside)) { e.preventDefault(); first?.focus(); }
    };
    document.addEventListener("keydown", onKey);
    return () => { cancelAnimationFrame(raf); document.removeEventListener("keydown", onKey); };
  }, [drawer, closeNav]);

  useEffect(() => {
    const onHash = () => { setRoute(routeFromHash()); setSetupToken(setupTokenFromHash(window.location.hash)); };
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);

  // Several requests can be refused for the same token (the sign-in check and the overview's
  // own); the first refusal says why, and a later one must not replace it.
  const onAuth = useCallback((msg: string) => {
    const had = readToken() !== null;
    writeToken(null);
    setMe(null);
    const reason: SignInReason =
      providerError.current ? { error: providerError.current }
        : fromProvider.current ? { error: `You signed in, but Apelora did not accept the identity provider's token: ${msg}` }
        : submitted.current ? "rejected" : had ? "ended" : "required";
    setAuthNeeded((shown) => shown ?? reason);
    submitted.current = false;
    fromProvider.current = false;
    providerError.current = null;
  }, []);
  useEffect(() => whenSessionEnds(onAuth), [onAuth]);

  // After two-step sign-in was turned on or off: what this person may do has changed. The notice
  // that offered it may be gone, and with it the button that would get the focus back.
  const refreshMe = useCallback(() => {
    client.get("whoami")
      .then((who) => { setMe(who); requestAnimationFrame(() => { if (document.activeElement === document.body) mainRef.current?.focus(); }); })
      .catch((e: unknown) => { if (e instanceof ApiRequestError && e.unauthenticated) onAuth(e.message); });
  }, [onAuth]);

  const check = useCallback(() => {
    setApi({ kind: "checking" });
    setAuthNeeded(null);
    setClusterLoad(null);
    setUnknownCaller(false);
    client.get("health")
      .then((health) => {
        setApi({ kind: "up", health });
        setAttempt((n) => n + 1);
        client.get("whoami")
          .then((who) => { submitted.current = false; fromProvider.current = false; setMe(who); })
          .catch((e: unknown) => { if (e instanceof ApiRequestError && e.unauthenticated) onAuth(e.message); else setUnknownCaller(true); });
      })
      .catch(() => setApi({ kind: "down" }));
  }, [onAuth]);

  // Back from the identity provider (?code&state): finish signing in, then tidy the address.
  const [returning, setReturning] = useState(() => new URL(window.location.href).searchParams.has("state"));
  useEffect(() => {
    if (!returning) { check(); return; }
    finishOidcSignIn()
      .then((r) => {
        window.history.replaceState(null, "", `${window.location.pathname}${r?.returnTo ?? ""}`);
        setRoute(routeFromHash()); // replaceState fires no hashchange
        if (r) { writeToken(r.token); fromProvider.current = true; }
        setReturning(false);
      })
      .catch((e: unknown) => {
        window.history.replaceState(null, "", window.location.pathname);
        providerError.current = messageOf(e);
        setReturning(false);
      });
  }, [returning, check]);

  // Ends the session on the server first (a password session is revoked there), then forgets
  // the token in this tab whatever the answer.
  const signOut = useCallback(async () => {
    let failed: string | null = null;
    try { await client.request("sign_out", {}); } catch (e) {
      if (!(e instanceof ApiRequestError && e.unauthenticated)) failed = messageOf(e);
    }
    writeToken(null);
    setMe(null);
    setAuthNeeded(failed ? { error: `You are signed out in this tab, but the control plane could not be told (${failed}). Your session ends on its own within an hour.` } : "signed-out");
  }, []);

  const up = api.kind === "up" ? api.health : null;
  const controlPlane =
    api.kind === "checking"
      ? { tone: "pending" as const, value: "Checking…" }
      : api.kind === "down"
        ? { tone: "off" as const, value: "Not reachable" }
        : { tone: "ok" as const, value: `Running · ${api.health.provider === "mock" ? "mock data" : "Incus"}` };
  const incusConnected = !!up?.incus.connected;
  const cluster = clusterLoad?.kind === "ok" ? clusterLoad.data : null;
  const incusVersion = cluster?.server.serverVersion ?? null;
  const incusError = clusterLoad?.kind === "error" ? clusterLoad.message : null;
  // Counted from the same answer as the member table below, so the summary never contradicts it.
  const memberCount = cluster ? plural(cluster.members.length, "member") : null;
  const incus = up
    ? incusConnected
      ? { tone: "ok" as const, value: `Connected${incusVersion ? ` · Incus ${incusVersion}` : ""}${memberCount ? `, ${memberCount}` : ""}` }
      : up.provider === "mock"
        ? { tone: "pending" as const, value: `Mock · ${memberCount ? `${memberCount}, ` : ""}not a real cluster` }
        : { tone: "off" as const, value: "Unreachable" }
    : { tone: "pending" as const, value: "Unknown" };
  const mock = up?.provider === "mock";
  const badge = incusConnected ? "Connected" : mock ? MOCK_LABEL : "Not connected";
  const ready = !!up && !authNeeded;
  const views = VIEWS.filter((v) => !("needs" in v) || !me || me.permissions.includes(v.needs)).map((v) => ({ ...v, label: labelOf(v.id, me) ?? v.label }));
  const waiting = useApprovalsWaiting(me, route.hash);
  // Identity & Access pages are offered only once we know what the caller holds.
  const identityViews = me ? IDENTITY_PAGES.filter((p) => holds(me, ...p.any)) : [];
  const current: ViewId = views.some((v) => v.id === view) || (view === "instances" && instanceRoute(route.hash)) || identityViews.some((p) => p.id === view) || (!!me && isAccountPage(view)) ? view : "overview";

  if (setupToken !== null) {
    return (
      <div className="h-full overflow-auto bg-base-100 text-base-content">
        <SetPasswordPage token={setupToken} health={up} onDone={() => { window.location.hash = "#/"; }} />
      </div>
    );
  }

  if (authNeeded && api.kind !== "down") {
    return (
      <div className="h-full overflow-auto bg-base-100 text-base-content">
        <SignInPage reason={authNeeded} health={up} onToken={(t) => { writeToken(t); submitted.current = true; check(); }} />
      </div>
    );
  }

  return (
    <MockData.Provider value={mock}>
      <div className="flex h-full flex-col overflow-hidden bg-base-100 text-base-content">
        <header inert={drawer} className="flex min-h-12 shrink-0 items-center gap-3 border-b border-base-300 px-4">
          {ready && (
            <button
              ref={menuButton} type="button" className="btn btn-ghost btn-sm gap-2 px-2 md:hidden"
              aria-expanded={drawer} aria-controls={NAV_ID} onClick={() => setNavOpen(true)} data-testid="menu-button"
            >
              <svg viewBox="0 0 16 16" className="size-4" aria-hidden="true"><path d="M2 4h12M2 8h12M2 12h12" fill="none" stroke="currentColor" strokeWidth="1.5" /></svg>
              Menu
            </button>
          )}
          <img src="/logo.svg" alt="" className="size-6 shrink-0" />
          {/* On phones the drawer carries the product name; the header keeps it for screen readers. */}
          <span className="whitespace-nowrap text-sm font-semibold max-sm:sr-only">Apelora Fabric Console</span>
          <span className="badge badge-sm badge-ghost shrink-0" data-testid="mock-badge" title="Shows whether the data below comes from a real Incus cluster.">{badge}</span>
          {me && <div className="ml-auto flex min-w-0 justify-end"><UserMenu me={me} onAuth={onAuth} onSignOut={() => void signOut()} onChanged={refreshMe} /></div>}
        </header>

        {/* daisyUI drawer: from `md` it stays open as the sidebar (`md:drawer-open`); below that the Menu button opens it. */}
        <div className="drawer min-h-0 flex-1 grid-rows-[minmax(0,1fr)] md:drawer-open">
          <input
            id={NAV_TOGGLE} type="checkbox" className="drawer-toggle" tabIndex={-1} aria-hidden="true"
            checked={drawer} onChange={(e) => (e.target.checked ? setNavOpen(true) : closeNav("menu"))}
          />
          <div className="drawer-content flex min-h-0 flex-col" inert={drawer}>
            <main ref={mainRef} tabIndex={-1} className="min-h-0 min-w-0 flex-1 overflow-auto focus:outline-none" data-view={current}>
              <div className="mx-auto flex w-full max-w-5xl flex-col gap-6 px-4 py-8">
                {(!ready || !SINGLE_SECTION.has(current)) && <h1 className="text-lg font-semibold">{labelOf(current, me)}</h1>}

                {ready && <SecondFactorNeeded needed={me?.mfaNeeded ?? null} onAuth={onAuth} onChanged={refreshMe} />}

                {current === "overview" && (
                  <section aria-label="Service status" aria-live="polite" className="divide-y divide-base-300 rounded-box border border-base-300" data-testid="status">
                    <StatusRow label="Control plane" {...controlPlane} />
                    <StatusRow label="Incus cluster" {...incus} />
                    {up && <StatusRow label="Authentication" tone={up.auth === "tokens" ? "ok" : "off"} value={up.auth === "tokens" ? "Sign-in required" : "Disabled (development only)"} />}
                  </section>
                )}


                {current === "overview" && !incusConnected && (
                  <section className="flex flex-col items-start gap-3 rounded-box border border-dashed border-base-300 p-6" data-testid="empty-state">
                    {api.kind === "down" ? (
                      <>
                        <h2 className="font-semibold">The control plane does not answer</h2>
                        <p className="text-sm text-base-content/70">Ask the person who runs Apelora to start it, then check again.</p>
                        <p className="text-sm"><DocsLink href={DOCS.apiOutage}>What to do when the control plane is down</DocsLink></p>
                      </>
                    ) : up?.provider === "incus" ? (
                      <>
                        <h2 className="font-semibold">Incus does not answer</h2>
                        <p className="text-sm text-base-content/70">The control plane is set up for an Incus cluster but cannot reach it{incusError ? `: ${incusError}` : "."}</p>
                        <p className="text-sm"><DocsLink href={DOCS.incusTroubleshooting}>Incus troubleshooting</DocsLink></p>
                      </>
                    ) : (
                      <>
                        <h2 className="font-semibold">Showing a mock cluster</h2>
                        <p className="text-sm text-base-content/70">The members and instances here are sample data. To manage your own servers, connect the control plane to your Incus cluster.</p>
                        <p className="text-sm"><DocsLink href={DOCS.connectIncus}>Connect Apelora to Incus</DocsLink></p>
                      </>
                    )}
                    <button type="button" className={`btn btn-sm ${authNeeded ? "btn-outline" : "btn-primary"}`} onClick={check} disabled={api.kind === "checking"}>
                      Check again
                    </button>
                  </section>
                )}

                {ready && (
                  <div key={`${current}-${attempt}`} className="flex flex-col gap-6">
                    {current === "overview" && <ApprovalsWaiting count={waiting} />}
                    {current === "overview" && me && setsUp(me) && <FirstSteps onAuth={onAuth} />}
                    {current === "overview" && me?.permissions.includes("read-inventory") && <AlertsAtAGlance onAuth={onAuth} />}
                    {current === "overview" && (me?.permissions.includes("read-inventory") || (!me && unknownCaller)) && <Members onAuth={onAuth} onLoad={setClusterLoad} />}
                    {current === "overview" && me && !me.permissions.includes("read-inventory") && <YourAccess me={me} onAuth={onAuth} />}
                    {current === "health" && <HealthView onAuth={onAuth} />}
                    {current === "applications" && <ApplicationsView me={me} onAuth={onAuth} />}
                    {current === "instances" && (() => {
                      const r = instanceRoute(route.hash);
                      return r ? <InstanceDetailView key={route.hash} project={r.project} name={r.name} me={me} onAuth={onAuth} /> : <InstancesView me={me} onAuth={onAuth} />;
                    })()}
                    {current === "servers" && <ServersView tab={route.tab} me={me} onAuth={onAuth} />}
                    {current === "networks" && <NetworksView me={me} onAuth={onAuth} />}
                    {current === "storage" && <StorageView me={me} onAuth={onAuth} />}
                    {current === "audit" && <AuditView me={me} onAuth={onAuth} />}
                    {current === "alerts" && <AlertsView onAuth={onAuth} />}
                    {current === "operations" && (() => {
                      const id = jobRoute(route.hash);
                      return id ? <JobDetailView key={id} id={id} onAuth={onAuth} /> : <OperationsView onAuth={onAuth} />;
                    })()}
                    {current === "administration" && <AdministrationView me={me} onAuth={onAuth} />}
                    {me && isIdentityPage(current) && <IdentityPage id={current} me={me} onAuth={onAuth} />}
                    {me && isAccountPage(current) && <AccountPage id={current} me={me} onAuth={onAuth} />}
                  </div>
                )}
              </div>
            </main>
          </div>

          {ready && (
            <div className="scroll-cue drawer-side h-full">
              <label htmlFor={NAV_TOGGLE} aria-hidden="true" className="drawer-overlay" />
              <nav
                id={NAV_ID} ref={navRef} aria-label="Console" data-testid="console-nav"
                className="flex min-h-full w-64 flex-col gap-4 border-r border-base-300 bg-base-100 px-2 py-4 md:w-56 md:py-2"
              >
                <div className="flex items-center justify-between gap-2 md:hidden">
                  <span className="px-2 text-sm font-semibold">Apelora Fabric Console</span>
                  <button type="button" className="btn btn-ghost btn-sm" onClick={() => closeNav("menu")}>Close<span className="sr-only"> menu</span></button>
                </div>
                {navSections(views, identityViews).map((section, i) => {
                  // Group names and links start at the same x: 8 px of `nav` padding plus 8 px each.
                  const list = (
                    <ul className="menu menu-sm w-full p-0">
                      {section.items.map((v) => (
                        <li key={v.id}>
                          <a
                            href={`#/${v.id}${v.id === "identity/policies" && waiting > 0 ? "?approvals" : ""}`} aria-current={current === v.id ? "page" : undefined} className={`px-2 ${current === v.id ? "menu-active" : ""}`}
                            onClick={() => { if (drawer) closeNav("main"); }}
                          >{v.label}{v.id === "identity/policies" && waiting > 0 && <span className="badge badge-sm badge-warning" data-testid="nav-approvals">{waiting}<span className="sr-only"> {waiting === 1 ? "request waits" : "requests wait"} for your approval</span></span>}</a>
                        </li>
                      ))}
                    </ul>
                  );
                  if (!section.group) return <div key={`top-${i}`}>{list}</div>;
                  const id = `nav-${section.group.toLowerCase().replace(/[^a-z]+/g, "-")}`;
                  return (
                    <div key={id} role="group" aria-labelledby={id} data-testid={section.group === IDENTITY_GROUP ? "nav-identity" : id} className="flex flex-col gap-1">
                      <p id={id} className="px-2 text-xs font-semibold text-base-content/70">{section.group}</p>
                      {list}
                    </div>
                  );
                })}
              </nav>
            </div>
          )}
        </div>
      </div>
    </MockData.Provider>
  );
}
