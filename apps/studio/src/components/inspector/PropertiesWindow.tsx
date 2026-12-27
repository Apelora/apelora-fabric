import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ModuleInstanceSchema, isDesignCopy, runtimeImage, MAX_VOLUMES, MAX_REPLICAS, PLATFORMS, PLATFORM_INFO, applicationDemand, availabilityOf, budgetIssues, cableColorOf, readinessOf, ReadinessSchema, restartsElsewhere, effectiveSize, formatMemory, platformOf, portOf, replicasOf, tagNet, volumesOf, type ModuleClass, type ApplicationAssembly, type InternetAccess, type PlatformId, type Readiness, type ResourceBudget, type Volume } from "@apelora/assembly-model";
import type { InstanceViewAddress } from "@apelora/api-client";
import { allClasses, lookupClass } from "@apelora/module-catalog";
import { whatRuns } from "../../features/catalog/runs";
import { client, messageOf } from "../../features/deploy/api";
import { useLive } from "../../features/deploy/live";
import { useStudio, useStudioApi } from "../../features/editor/context";
import { diagnosticsFor, type PropsTarget } from "../../features/editor/store";
import { draftFromPorts, useCustomCatalog, withBuild } from "../../features/catalog/customCatalog";
import { followed, imageName, useNewestBuild } from "../../features/catalog/newerBuild";
import type { PinnedImage } from "../../features/catalog/imageDraft";
import { categoryColor } from "../../features/editor/categories";
import { IconBox, IconTrash, IconX } from "../icons";
import { ConfigForm } from "./ConfigForm";
import { MetricsSection } from "./MetricsSection";
import { NumberField, PortSection, nicStatus } from "./PropertiesInspector";
import { ShapeProperties, Swatches } from "./ShapeProperties";
import { moveChoice, tabStop } from "../chrome/roving";
import { DOCS, DocsLink } from "../chrome/DocsLink";
import { PublicAddress } from "../deploy/PublicAddress";

const W = 420;

type Api = ReturnType<typeof useStudioApi>;

function targetRect(t: PropsTarget): DOMRect | null {
  const sel = t.kind === "module" ? `[data-testid=module-node][data-node-id="${t.id}"]` : t.kind === "shape" ? `[data-testid=shape-node][data-shape-id="${t.id}"]` : null;
  return sel ? document.querySelector(sel)?.getBoundingClientRect() ?? null : null;
}

function Section({ title, children, right }: { title: string; children: React.ReactNode; right?: React.ReactNode }) {
  return (
    <section>
      <div className="mb-2 flex items-center justify-between"><h3 className="text-xs font-semibold text-base-content/70">{title}</h3>{right}</div>
      {children}
    </section>
  );
}

/** The addresses others reach an instance at: its global ones (not loopback or link-local). */
const reachable = (as: readonly InstanceViewAddress[]) => as.filter((a) => a.scope === "global").map((a) => a.address);

/**
 * Where a deployed module runs: each replica's server and addresses, and its service address.
 * Addresses are read only while this window shows them (one request per replica, again when a
 * replica appears or changes status), so the status every open canvas polls stays one listing.
 */
function RunningSection({ moduleId }: { moduleId: string }) {
  const watching = useLive((s) => s.application !== null);
  const instances = useLive((s) => s.byModule[moduleId]);
  const service = useLive((s) => s.services[moduleId]);
  const [reads, setReads] = useState<Record<string, { addresses: string[] } | { error: string }>>({});
  const key = (instances ?? []).map((i) => `${i.project}/${i.instance}:${i.status}`).join(",");
  useEffect(() => {
    let current = true;
    for (const i of instances ?? []) {
      client.request("instance_page", { params: { project: i.project, name: i.instance } }).then(
        (p) => { if (current) setReads((r) => ({ ...r, [i.instance]: { addresses: reachable(p.instance.addresses) } })); },
        (e: unknown) => { if (current) setReads((r) => ({ ...r, [i.instance]: { error: messageOf(e) } })); },
      );
    }
    return () => { current = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  if (!watching) return null;
  if (!instances?.length) return <Section title="Running"><p className="text-xs text-base-content/60" data-testid="running-none">Not deployed yet: deploy the application to run this module.</p></Section>;
  return (
    <Section title="Running">
      <ul className="flex flex-col gap-2" data-testid="running-instances">
        {instances.map((i) => {
          const failing = i.health?.health === "unhealthy";
          const read = reads[i.instance];
          return (
            <li key={i.instance} data-testid="running-instance" data-instance={i.instance} className="text-xs">
              <div className="flex items-baseline justify-between gap-3">
                <span className="flex min-w-0 items-center gap-2">
                  <span className={`status shrink-0 ${i.status !== "Running" ? "status-warning" : failing ? "status-error" : "status-success"}`} aria-hidden="true" />
                  <span className="truncate font-mono">{i.instance}</span>
                </span>
                <span className="shrink-0 text-base-content/70">{i.status}{failing ? ", failing its check" : ""} on {i.location || "this server"}</span>
              </div>
              <p className="mt-1 pl-3 font-mono text-xs" data-testid="instance-addresses">
                {read === undefined ? <span className="font-sans text-base-content/60">Reading addresses…</span>
                  : "error" in read ? <span className="font-sans text-error">Addresses not read: {read.error}</span>
                  : read.addresses.length === 0 ? <span className="font-sans text-base-content/60">{i.status === "Running" ? "No address yet" : `No address while ${i.status.toLowerCase()}`}</span>
                  : <span className="select-all break-words">{read.addresses.join(", ")}</span>}
              </p>
            </li>
          );
        })}
      </ul>
      {service && <p className="mt-2 flex items-baseline justify-between gap-3 text-xs" data-testid="running-service"><span className="text-base-content/60">Service address</span><span className="select-all font-mono">{service}</span></p>}
    </Section>
  );
}

/** Where people outside reach what a gateway is cabled to, once that is deployed. */
function PublicAddresses({ gateway }: { gateway: string }) {
  const watching = useLive((s) => s.application !== null);
  const services = useLive((s) => s.services);
  const published = useLive((s) => s.published);
  const assembly = useStudio((s) => s.assembly);
  if (!watching) return null;
  const behind = new Set(assembly.spec.connections.filter((c) => c.source.moduleId === gateway).map((c) => c.target.moduleId));
  const open = [...behind].flatMap((m) => (services[m] ? (published[m] ?? []).map((port) => ({ module: m, address: services[m]!, port })) : []));
  return (
    <Section title="Addresses">
      {open.length === 0 ? <p className="text-xs text-base-content/70" data-testid="gateway-no-address">None yet. Cable this gateway to a module's port and deploy: the address appears here.</p> : (
        <ul className="flex flex-col gap-2 text-xs" data-testid="gateway-addresses">
          {open.map((o) => <li key={`${o.module}/${o.port.transport}/${o.port.port}`} className="flex flex-wrap items-baseline justify-between gap-x-3"><PublicAddress address={o.address} port={o.port} /><span className="text-base-content/70">{assembly.spec.modules.find((m) => m.id === o.module)?.name ?? o.module}</span></li>)}
        </ul>
      )}
    </Section>
  );
}

/** A volume name not used yet: `data`, then `data-2`… */
const freeVolumeName = (vs: Volume[]) => {
  const names = new Set(vs.map((v) => v.name));
  for (let i = 1; ; i++) { const n = i === 1 ? "data" : `data-${i}`; if (!names.has(n)) return n; }
};

/**
 * The module's persistent volumes. Every change is checked against the schema before it is
 * kept; an invalid one is refused with the reason and the field goes back to its value.
 */
function VolumesSection({ appId, cls, volumes }: { appId: string; cls: ModuleClass; volumes: Volume[] }) {
  const api = useStudioApi();
  const [error, setError] = useState<string | null>(null);
  const stateless = availabilityOf(cls) === "stateless";
  const commit = (next: Volume[]): boolean => {
    const r = ModuleInstanceSchema.shape.volumes.safeParse(next);
    if (!r.success) { setError(r.error.issues[0]?.message ?? "invalid volume"); return false; }
    setError(null);
    api.getState().setModuleVolumes(appId, next);
    return true;
  };
  const change = (i: number, patch: Partial<Volume>) => commit(volumes.map((v, j) => (j === i ? { ...v, ...patch } : v)));
  // One choice for the whole module: its volumes are all on the shared pool or all on its server's own.
  const shared = volumes.length > 0 && restartsElsewhere(volumes);
  const withClass = (v: Volume, replicated: boolean): Volume => { const { class: _old, ...rest } = v; return replicated ? { ...rest, class: "data-replicated" } : rest; };
  const setShared = (replicated: boolean) => commit(volumes.map((v) => withClass(v, replicated)));
  if (stateless) {
    return <Section title="Volumes"><p className="text-xs text-base-content/60" data-testid="volumes-stateless">Stateless modules keep no data: their replicas can be recreated on any server.</p></Section>;
  }
  return (
    <Section title={`Volumes (${volumes.length})`} right={volumes.length < MAX_VOLUMES ? (
      <button className="btn btn-ghost btn-xs" data-testid="add-volume" onClick={() => commit([...volumes, withClass({ name: freeVolumeName(volumes), sizeMiB: 1024, path: `/srv/${freeVolumeName(volumes)}` }, shared)])}>Add volume</button>
    ) : undefined}>
      <div data-testid="volumes">
        {volumes.length > 0 && (
          <label className="mb-2 flex flex-col gap-1 text-xs text-base-content/70">
            Where the data lives
            <select className="select select-xs w-full" value={shared ? "data-replicated" : "data-local"} data-testid="volume-class" aria-label="Where the data lives"
              onChange={(e) => setShared(e.currentTarget.value === "data-replicated")}>
              <option value="data-local">On its server's own disks</option>
              <option value="data-replicated">On the shared pool: restarts on another server</option>
            </select>
          </label>
        )}
        {shared && <p className="mb-2 text-xs text-base-content/60" data-testid="volume-shared-note">This needs a shared storage pool in the cluster. Without one, the deployment is refused. <DocsLink href={DOCS.sharedPools}>About shared pools</DocsLink></p>}
        {volumes.length === 0 ? <p className="text-xs text-base-content/60">None. Add one for data that must survive restarts and redeployments.</p> : (
          <ul className="flex flex-col gap-2">
            {volumes.map((v, i) => (
              <li key={`${i}-${v.name}`} className="rounded-box border border-base-300 p-2" data-testid="volume-row">
                <div className="flex items-center gap-1">
                  <input key={v.name} defaultValue={v.name} aria-label={`Name of volume ${i + 1}`} className="input input-xs min-w-0 flex-1 font-mono" data-testid="volume-name"
                    onBlur={(e) => { const n = e.currentTarget.value.trim(); if (n !== v.name && !change(i, { name: n })) e.currentTarget.value = v.name; }}
                    onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
                  <button className="btn btn-ghost btn-xs" aria-label={`Remove volume ${v.name}`} data-testid="remove-volume" onClick={() => commit(volumes.filter((_, j) => j !== i))}><IconTrash size={12} /></button>
                </div>
                <div className="mt-1 flex gap-1">
                  <input key={v.path} defaultValue={v.path} aria-label={`Mount path of ${v.name}`} className="input input-xs min-w-0 flex-[2] font-mono" data-testid="volume-path"
                    onBlur={(e) => { const p = e.currentTarget.value.trim(); if (p !== v.path && !change(i, { path: p })) e.currentTarget.value = v.path; }}
                    onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
                  <label className="flex min-w-0 flex-1 items-center gap-1 text-xs text-base-content/70">
                    <input key={v.sizeMiB} type="number" min={1} step={1} defaultValue={v.sizeMiB / 1024} aria-label={`Size of ${v.name} in GiB`} className="input input-xs min-w-0 flex-1 tabular-nums" data-testid="volume-size"
                      onBlur={(e) => { const g = Number(e.currentTarget.value); const mib = Math.round(g * 1024); if (mib !== v.sizeMiB && (!Number.isFinite(g) || !change(i, { sizeMiB: mib }))) e.currentTarget.value = String(v.sizeMiB / 1024); }}
                      onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
                    GiB
                  </label>
                </div>
              </li>
            ))}
          </ul>
        )}
        {error && <p role="alert" className="mt-1 text-xs text-error" data-testid="volume-error">{error}</p>}
        <p className="mt-1 text-xs text-base-content/60">Each instance gets its own. Removing the module keeps the data; delete it in the Fabric Console.</p>
      </div>
    </Section>
  );
}

/**
 * The application check: a command run inside each instance, exit 0 meaning ready. The load
 * balancer's port check only proves a port accepts connections. Arguments are separated by spaces
 * (no shell, no quoting); the control plane checks it again.
 */
function ReadinessSection({ appId, cls, current, own }: { appId: string; cls: ModuleClass; current: Readiness | undefined; own: boolean }) {
  const api = useStudioApi();
  const [error, setError] = useState<string | null>(null);
  const text = current?.command.join(" ") ?? "";
  const save = (raw: string, secs: number | undefined) => {
    const command = raw.trim().split(/\s+/).filter(Boolean);
    if (command.length === 0) { setError(null); api.getState().setModuleReadiness(appId, undefined); return true; }
    const r = ReadinessSchema.safeParse({ command, ...(secs ? { timeoutSecs: secs } : {}) });
    if (!r.success) { setError(r.error.issues[0]?.message ?? "invalid command"); return false; }
    setError(null);
    api.getState().setModuleReadiness(appId, r.data);
    return true;
  };
  return (
    <Section title="Application check">
      <div data-testid="readiness">
        <p className="text-xs text-base-content/60" data-testid="readiness-about">A command run inside each instance as an unprivileged user; the instance is ready when it exits 0.</p>
        <div className="mt-1 flex gap-1">
          <input key={text} defaultValue={text} placeholder="pg_isready -q" aria-label="Readiness command" className="input input-xs min-w-0 flex-[3] font-mono" data-testid="readiness-command"
            onBlur={(e) => { if (e.currentTarget.value.trim() !== text && !save(e.currentTarget.value, current?.timeoutSecs)) e.currentTarget.value = text; }}
            onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
          <label className="flex min-w-0 flex-1 items-center gap-1 text-xs text-base-content/70">
            <input key={current?.timeoutSecs ?? 5} type="number" min={1} max={15} defaultValue={current?.timeoutSecs ?? 5} aria-label="Seconds before the command counts as failing" className="input input-xs min-w-0 flex-1 tabular-nums" data-testid="readiness-timeout" disabled={!current}
              onBlur={(e) => { const n = Number(e.currentTarget.value); if (current && n !== (current.timeoutSecs ?? 5) && !save(text, n)) e.currentTarget.value = String(current.timeoutSecs ?? 5); }}
              onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
            s
          </label>
        </div>
        {error && <p role="alert" className="mt-1 text-xs text-error" data-testid="readiness-error">{error}</p>}
        {!own && current && <p className="mt-1 text-xs text-base-content/60" data-testid="readiness-from-class">From {cls.displayName}'s class.</p>}
      </div>
    </Section>
  );
}

/** Whether the module's own image is the newest build of its tag, and one step to take a newer one. */
function BuildRow({ cls }: { cls: ModuleClass }) {
  const api = useStudioApi();
  const image = followed(cls);
  const build = useNewestBuild(image);
  if (!image || !build || build.kind === "offline") return null;
  const take = (pinned: PinnedImage) => {
    const next = withBuild(cls, pinned);
    useCustomCatalog.getState().save(next);
    api.getState().followClass(cls, next);
    api.getState().toast("success", `${cls.displayName} has the newer build. It runs after you publish and deploy.`);
  };
  return (
    <>
      <dt className="self-baseline text-base-content/60">Build</dt>
      <dd className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-1 self-baseline" data-testid="module-build" data-state={build.kind}>
        <span role="status" className={`min-w-0 break-words ${build.kind === "asking" ? "text-base-content/70" : ""}`}>
          {build.kind === "asking" ? "Checking…"
            : build.kind === "newest" ? `Newest of ${image.tag}`
            : build.kind === "unknown" ? `Not checked. ${build.why}`
            : `A newer ${image.tag} is available.`}
        </span>
        {build.kind === "newer" && <button type="button" className="btn btn-xs" data-testid="take-build" onClick={() => take(build.pinned)}>Use it</button>}
      </dd>
    </>
  );
}

function ModuleBody({ id, tab }: { id: string; tab: "general" | "config" | "ports" | "issues" }) {
  const api = useStudioApi();
  const assembly = useStudio((s) => s.assembly);
  const diagnostics = useMemo(() => diagnosticsFor(assembly), [assembly]);
  const app = assembly.spec.modules.find((a) => a.id === id);
  const layout = assembly.editor.nodes.find((n) => n.id === id);
  if (!app || !layout) return null;
  const cls = lookupClass(app.classRef.name, app.classRef.version);
  // What this browser's catalog has now under the same name, when the design keeps another definition.
  const current = cls && isDesignCopy(cls) ? allClasses().find((c) => c.id === cls.id && c.version !== cls.version) : undefined;
  const oci = cls && runtimeImage(cls, app.config);
  const image = oci && "reference" in oci ? oci : undefined;
  const size = effectiveSize(layout, app.ports, assembly.editor.density);
  const mine = diagnostics.filter((d) => d.moduleId === app.id);

  if (tab === "config") return cls?.properties?.length ? <ConfigForm app={app} /> : <p className="text-xs text-base-content/60" data-testid="no-config">This module has no configuration fields.</p>;
  if (tab === "ports") return <div className="flex flex-col gap-4" data-testid="ports-tab"><PortSection appId={app.id} ports={app.ports} direction="input" /><PortSection appId={app.id} ports={app.ports} direction="output" /></div>;
  if (tab === "issues") {
    return mine.length === 0 ? <p className="text-xs text-base-content/60" data-testid="no-issues">No issues for this module.</p> : (
      <ul className="flex flex-col gap-2" data-testid="inspector-diagnostics">{mine.map((d, i) => <li key={i} className="text-xs"><span className={`badge badge-xs mr-1 ${d.severity === "error" ? "badge-error" : "badge-warning"}`}>{d.severity}</span>{d.message}{d.hint && <span className="block pl-1 text-base-content/60">{d.hint}</span>}</li>)}</ul>
    );
  }
  return (
    <div className="flex flex-col gap-4" data-testid="inspector-module">
      <label className="fieldset">
        <span className="fieldset-legend text-xs">Instance name</span>
        <input key={app.name} defaultValue={app.name} data-testid="instance-name" className="input input-sm w-full" onBlur={(e) => api.getState().rename(app.id, e.currentTarget.value)} onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
      </label>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-xs">
        <dt className="text-base-content/60">Class</dt><dd className="truncate">{cls?.displayName ?? app.classRef.name} <span className="text-base-content/70">v{app.classRef.version.replace(/-c[0-9a-f]{8}.*$/, "")}</span></dd>
        {image && <><dt className="text-base-content/60">Image</dt><dd className="truncate font-mono" title={image.reference} data-testid="module-image">{imageName(image)}</dd></>}
        {cls && <BuildRow key={`${cls.id}@${cls.version}`} cls={cls} />}
        <dt className="text-base-content/60">Id</dt><dd className="truncate font-mono">{app.id}</dd>
        <dt className="text-base-content/60">Network</dt><dd className="truncate" data-testid="nic-status">{nicStatus(assembly, app.id)}</dd>
        <dt className="text-base-content/60">Size</dt><dd className="tabular-nums" data-testid="node-size">{size.width} × {size.height}{layout.custom && <button className="link ml-2" onClick={() => api.getState().resetSize(app.id)}>reset</button>}</dd>
      </dl>
      {cls && current && (
        <div className="rounded-box border border-base-300 bg-base-200 p-3 text-xs" data-testid="class-differs">
          <p>This design has its own version of {cls.displayName}. The one in your catalog is different.</p>
          <button className="btn btn-xs mt-2" data-testid="use-current-class" onClick={() => { api.getState().followClass(cls, current, [app.id]); api.getState().toast("success", `${app.name} uses the ${current.displayName} of your catalog. Undo brings the design's own back.`); }}>Use the one in my catalog</button>
        </div>
      )}
      {whatRuns(cls) === "design"
        ? <p className="text-xs" data-testid="design-only"><strong className="font-medium">Design only.</strong> {cls?.composition ? "A component is not deployed yet: use its modules one by one to run them." : "Nothing runs for this module when the application is deployed: no image is set for it yet."}</p>
        : whatRuns(cls) === "runs" ? <RunningSection moduleId={app.id} />
        : cls?.id === "gateway" && <PublicAddresses gateway={app.id} />}
      <Section title="Resources (request)">
        <div className="flex gap-2">
          <NumberField label="vCPU" value={app.resources.cpu} min={1} step={1} testId="res-cpu" onCommit={(n) => api.getState().setRes(app.id, { cpu: n })} />
          <NumberField label="Memory MiB" value={app.resources.memoryMiB} min={64} step={64} testId="res-mem" onCommit={(n) => api.getState().setRes(app.id, { memoryMiB: n })} />
        </div>
      </Section>
      {cls?.runtime && (
        <Section title="Availability">
          {availabilityOf(cls) === "stateless" ? (
            <div data-testid="availability">
              <div className="flex gap-2">
                <NumberField label="Replicas" value={replicasOf(cls, app)} min={1} max={MAX_REPLICAS} step={1} testId="replicas" onCommit={(n) => api.getState().setReplicaCount(app.id, n)} />
                <div className="flex-1" />
              </div>
              <p className="mt-1 text-xs text-base-content/60">Stateless: replicas run on different cluster members, and a lost one is recreated automatically.</p>
            </div>
          ) : (
            <p className="text-xs text-base-content/60" data-testid="availability">
              {availabilityOf(cls) === "stateful" ? "Stateful" : "Singleton"}: runs as one instance. {restartsElsewhere(volumesOf(cls, app)) ? "If its server fails, it restarts on another one with its data. An instance lost in another way is reported, not recreated." : "A lost instance is reported, not recreated automatically."}
            </p>
          )}
          {cls.runtime.kind === "incus-vm" && (
            <div className="mt-2" data-testid="live-migration">
              <label className="flex min-h-6 items-center gap-2 text-xs">
                <input type="checkbox" className="checkbox checkbox-xs" checked={!!app.liveMigration} disabled={volumesOf(cls, app).length > 0} data-testid="live-migration-toggle" onChange={(e) => api.getState().setModuleLiveMigration(app.id, e.currentTarget.checked)} />
                Keep running when moved (live migration)
              </label>
              <p className="mt-1 text-xs text-base-content/60">
                {volumesOf(cls, app).length > 0
                  ? "Not with volumes on its server's own pool: they cannot follow a running VM."
                  : "Moves to another server with a pause of under a second, also during server maintenance."}
              </p>
            </div>
          )}
        </Section>
      )}
      {cls?.runtime && <VolumesSection appId={app.id} cls={cls} volumes={volumesOf(cls, app)} />}
      {cls?.runtime && <ReadinessSection appId={app.id} cls={cls} current={readinessOf(cls, app)} own={!!app.readiness} />}
      {cls?.runtime && (
        <Section title="Internet access">
          <label className="fieldset">
            <span className="sr-only">Internet access</span>
            <select className="select select-sm w-full" value={app.internet ?? "none"} data-testid="internet-access" onChange={(e) => api.getState().setInternetAccess(app.id, e.target.value as InternetAccess)}>
              <option value="none">None</option>
              <option value="web">Web and DNS (ports 80, 443, 53)</option>
              <option value="any">Any port</option>
            </select>
          </label>
          <p className="mt-1 text-xs text-base-content/60">Outside the application only; inside it, only cables allow traffic.</p>
        </Section>
      )}
      {cls?.composition && (
        <Section title={`Contents (${cls.composition.modules.length})`} right={<button className="btn btn-ghost btn-xs" data-testid="ungroup" onClick={() => api.getState().ungroupSelection(app.id)}>Ungroup</button>}>
          <div data-testid="component-contents">
            <ul className="flex flex-col gap-1 text-xs">{cls.composition.modules.map((x) => <li key={x.id} className="truncate">{x.name} <span className="text-base-content/70">· {lookupClass(x.classRef.name, x.classRef.version)?.displayName ?? x.classRef.name}</span></li>)}</ul>
            <p className="mt-1 text-xs text-base-content/70">Its <span className="font-mono">net</span> plugs every inner module into the network.</p>
          </div>
        </Section>
      )}
      {cls && <MetricsSection cls={cls} app={app} />}
      <div className="flex gap-2">
        <button className="btn btn-sm btn-outline flex-1" data-testid="save-as-class" title="Turn this module, with its ports, into a reusable catalog module" disabled={!!cls?.composition} onClick={() => useCustomCatalog.getState().openDesigner(draftFromPorts(app.name, app.ports, app.resources, cls?.iconAssetPath ?? "generic-box", cls, app.config, app.volumes))}><IconBox size={14} />Save as custom module…</button>
        <button className="btn btn-sm btn-outline" data-testid="delete-module" onClick={() => { api.getState().deleteElements([app.id], []); }}><IconTrash size={14} />Delete</button>
      </div>
    </div>
  );
}

function CableBody({ id, api, assembly }: { id: string; api: Api; assembly: ApplicationAssembly }) {
  const conn = assembly.spec.connections.find((c) => c.id === id);
  if (!conn) return null;
  const sa = assembly.spec.modules.find((a) => a.id === conn.source.moduleId);
  const ta = assembly.spec.modules.find((a) => a.id === conn.target.moduleId);
  const sp = sa?.ports.find((p) => p.id === conn.source.portId);
  const tp = ta?.ports.find((p) => p.id === conn.target.portId);
  const custom = cableColorOf(assembly, conn.id);
  return (
    <div className="flex flex-col gap-3 text-xs" data-testid="inspector-connection">
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2">
        <dt className="text-base-content/60">From</dt><dd>{sa?.name} · {sp?.name} <span className="text-base-content/70">({sp?.type})</span></dd>
        <dt className="text-base-content/60">To</dt><dd>{ta?.name} · {tp?.name} <span className="text-base-content/70">({tp?.type})</span></dd>
        <dt className="text-base-content/60">Protocol</dt><dd>{sp?.type}</dd>
        <dt className="text-base-content/60">Id</dt><dd className="font-mono">{conn.id}</dd>
      </dl>
      <div className="flex flex-col gap-2">
        <span className="text-base-content/60">Colour</span>
        <Swatches value={custom ?? ""} label="Cable colour" testId="cable-colour" onPick={(c) => api.getState().setCableColorAction(conn.id, c)} />
        <button type="button" className="btn btn-xs btn-ghost self-start" data-testid="cable-colour-reset" disabled={!custom} onClick={() => api.getState().setCableColorAction(conn.id, null)}>
          {custom ? "Use protocol colour" : "Using protocol colour"}
        </button>
      </div>
      <div className="flex gap-2">
        <button className="btn btn-sm btn-outline flex-1" data-testid="cable-to-tag" onClick={() => { api.getState().cableToTagAction(conn.id); }}>Convert to link tag</button>
        <button className="btn btn-sm btn-outline" data-testid="delete-connection" onClick={() => api.getState().deleteElements([], [conn.id])}><IconTrash size={14} />Unplug</button>
      </div>
    </div>
  );
}

function TagBody({ name, api, assembly }: { name: string; api: Api; assembly: ApplicationAssembly }) {
  const members = tagNet(assembly, name);
  if (members.length === 0) return null;
  const outs = members.filter((m) => portOf(assembly, m.endpoint)?.direction === "output").length;
  return (
    <div className="flex flex-col gap-3 text-xs" data-testid="inspector-tag">
      <label className="fieldset"><span className="fieldset-legend text-xs">Link tag</span>
        <input key={name} defaultValue={name} data-testid="tag-name" className="input input-sm w-full font-mono" maxLength={32}
          onBlur={(e) => { const v = e.currentTarget.value.trim().toLowerCase(); if (v && v !== name && !api.getState().renameTagAction(name, v)) e.currentTarget.value = name; }}
          onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
      </label>
      <p className="text-base-content/60">Terminals with the same name are linked without a drawn cable. {members.length} terminals: {outs} output{outs === 1 ? "" : "s"}, {members.length - outs} input{members.length - outs === 1 ? "" : "s"}.</p>
      <ul className="flex flex-col gap-1" data-testid="tag-members">
        {members.map((m) => { const a = assembly.spec.modules.find((x) => x.id === m.endpoint.moduleId); const p = portOf(assembly, m.endpoint); return (
          <li key={m.id}><button type="button" className="btn btn-ghost btn-xs w-full justify-start font-normal" onClick={() => api.getState().selectNode(m.endpoint.moduleId)}><span className="badge badge-xs">{p?.direction === "output" ? "out" : "in"}</span>{a?.name}.{p?.name} <span className="text-base-content/70">({p?.type})</span></button></li>
        ); })}
      </ul>
      <div className="flex gap-2">
        <button className="btn btn-sm btn-outline flex-1" data-testid="tag-to-cable" disabled={!(outs === 1 && members.length - outs === 1)} title="Only a tag with one output and one input can become a cable" onClick={() => api.getState().tagToCableAction(name)}>Convert to cable</button>
        <button className="btn btn-sm btn-outline" data-testid="tag-remove" onClick={() => api.getState().removeTagAction(name)}><IconTrash size={14} />Remove tag</button>
      </div>
    </div>
  );
}

function AssemblyBody({ assembly }: { assembly: ApplicationAssembly }) {
  const api = useStudioApi();
  const d = useMemo(() => diagnosticsFor(assembly), [assembly]);
  const errors = d.filter((x) => x.severity === "error").length;
  const demand = applicationDemand(assembly, lookupClass);
  const platform = platformOf(assembly);
  const info = PLATFORM_INFO[platform];
  return (
    <div className="flex flex-col gap-4">
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-xs" data-testid="inspector-assembly">
        <dt className="text-base-content/60">Assembly</dt><dd className="truncate">{assembly.metadata.name}</dd>
        <dt className="text-base-content/60">Modules</dt><dd>{assembly.spec.modules.length}</dd>
        <dt className="text-base-content/60">Connections</dt><dd>{assembly.spec.connections.length}</dd>
        <dt className="text-base-content/60">Link tags</dt><dd>{(assembly.spec.links ?? []).length}</dd>
        <dt className="text-base-content/60">Zones and shapes</dt><dd>{(assembly.editor.shapes ?? []).length}</dd>
        <dt className="text-base-content/60">Requested</dt><dd data-testid="assembly-totals">{demand.cpu} vCPU · {formatMemory(demand.memoryMiB)}, once per replica</dd>
        <dt className="text-base-content/60">Issues</dt><dd>{errors} errors, {d.length - errors} warnings</dd>
        <dt className="text-base-content/60">Format</dt><dd className="truncate font-mono">{assembly.apiVersion}</dd>
      </dl>
      <section aria-label="Target platform" className="rounded-box border border-base-300 p-3" data-testid="platform-section">
        <label className="fieldset"><span className="fieldset-legend text-xs">Target platform</span>
          <select className="select select-sm w-full" data-testid="platform-select" value={platform} onChange={(e) => api.getState().setTarget(e.target.value as PlatformId)}>
            {PLATFORMS.map((p) => <option key={p} value={p}>{PLATFORM_INFO[p].name}{PLATFORM_INFO[p].status === "planned" ? " (planned)" : ""}</option>)}
          </select>
        </label>
        <p className="mt-2 text-xs text-base-content/70">{info.summary}</p>
        <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs" data-testid="platform-facts">
          <dt className="text-base-content/60">Guest agent</dt><dd>{info.guestAgent}</dd>
          <dt className="text-base-content/60">Disk formats</dt><dd>{info.diskFormats.join(", ")}</dd>
          <dt className="text-base-content/60">NIC models</dt><dd>{info.nicModels.join(", ")}</dd>
          <dt className="text-base-content/60">Packaging</dt><dd>{info.packaging}</dd>
        </dl>
        <p className="mt-2 text-xs text-base-content/70">The modules, ports and cables in your diagram stay the same whichever platform you pick; only these provider details change.</p>
      </section>
      <BudgetSection assembly={assembly} />
    </div>
  );
}

function BudgetSection({ assembly }: { assembly: ApplicationAssembly }) {
  const api = useStudioApi();
  const demand = applicationDemand(assembly, lookupClass);
  const problems = budgetIssues(assembly, lookupClass);
  const b = assembly.spec.budget;
  const field = (key: keyof ResourceBudget, label: string, testId: string) => (
    <label className="flex flex-col gap-1 text-xs">
      <span>{label}</span>
      <input type="number" min={0} step="any" className="input input-sm" data-testid={testId} value={b?.[key] ?? ""}
        onChange={(e) => { const t = e.target.value.trim(); api.getState().setBudget({ [key]: t === "" ? undefined : Number(t) }); }} />
    </label>
  );
  return (
    <section aria-label="Resource budget" className="rounded-box border border-base-300 p-3" data-testid="budget-section">
      <h3 className="text-xs font-semibold">Resource budget</h3>
      <p className="mt-1 text-xs text-base-content/70">The application asks for {demand.cpu} vCPU and {formatMemory(demand.memoryMiB)}, once per replica. Leave a bound empty for no limit.</p>
      <div className="mt-2 grid grid-cols-2 gap-2">
        {field("cpuMin", "Minimum vCPU", "budget-cpu-min")}
        {field("cpuMax", "Maximum vCPU", "budget-cpu-max")}
        {field("memoryMinMiB", "Minimum memory (MiB)", "budget-mem-min")}
        {field("memoryMaxMiB", "Maximum memory (MiB)", "budget-mem-max")}
      </div>
      {problems.map((p) => <p key={p.message} role="alert" className="mt-2 text-xs text-error" data-testid="budget-error">{p.message}</p>)}
    </section>
  );
}

const TABS: { id: "general" | "config" | "ports" | "issues"; label: string }[] = [
  { id: "general", label: "General" }, { id: "config", label: "Configuration" }, { id: "ports", label: "Ports" }, { id: "issues", label: "Issues" },
];

/** Floating, draggable properties window opened from the context menu, a double-click, or Enter. It does not block the canvas. */
export function PropertiesWindow() {
  const api = useStudioApi();
  const win = useStudio((s) => s.propsWin);
  const savedPos = useStudio((s) => s.propsPos);
  const assembly = useStudio((s) => s.assembly);
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ x: number; y: number } | null>(null);
  const key = win ? `${win.kind}:${"id" in win ? win.id : ""}` : "";

  // Place near the target the first time it opens (or at the position the user last dragged it to).
  useLayoutEffect(() => {
    if (!win) { setPos(null); return; }
    if (savedPos) { setPos(savedPos); return; }
    const r = targetRect(win);
    const w = Math.min(W, window.innerWidth - 16);
    let x = r ? r.right + 16 : window.innerWidth - w - 24;
    if (x + w > window.innerWidth - 8) x = r ? Math.max(8, r.left - w - 16) : 8;
    setPos({ x: Math.max(8, x), y: Math.max(56, Math.min(r ? r.top - 24 : 90, window.innerHeight - 460)) });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);

  // Close when the thing it shows disappears, or on Escape.
  useEffect(() => {
    if (!win) return;
    const gone =
      (win.kind === "module" && !assembly.spec.modules.some((a) => a.id === win.id)) ||
      (win.kind === "cable" && !assembly.spec.connections.some((c) => c.id === win.id)) ||
      (win.kind === "tag" && tagNet(assembly, win.id).length === 0) ||
      (win.kind === "shape" && !(assembly.editor.shapes ?? []).some((x) => x.id === win.id));
    if (gone) api.getState().closeProps();
  }, [win, assembly, api]);
  useEffect(() => {
    if (!win) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape" && !api.getState().menu && !api.getState().groupDialog && !api.getState().importErrors && !useCustomCatalog.getState().draft) api.getState().closeProps(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [win, api]);

  if (!win || !pos) return null;

  const drag = (e: React.PointerEvent) => {
    if ((e.target as HTMLElement).closest("button")) return;
    const start = { x: e.clientX - pos.x, y: e.clientY - pos.y };
    const move = (ev: PointerEvent) => setPos({ x: Math.max(0, Math.min(window.innerWidth - 120, ev.clientX - start.x)), y: Math.max(0, Math.min(window.innerHeight - 60, ev.clientY - start.y)) });
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", up);
      api.getState().setPropsPos({ x: Math.max(0, Math.min(window.innerWidth - 120, ev.clientX - start.x)), y: Math.max(0, Math.min(window.innerHeight - 60, ev.clientY - start.y)) });
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  let title = "Properties";
  let subtitle = "";
  let accent: string | undefined;
  let body: React.ReactNode = null;
  let tabs: React.ReactNode = null;

  if (win.kind === "module") {
    const app = assembly.spec.modules.find((a) => a.id === win.id);
    const cls = app ? lookupClass(app.classRef.name, app.classRef.version) : undefined;
    const tab = win.tab ?? "general";
    const nIssues = diagnosticsFor(assembly).filter((d) => d.moduleId === win.id).length;
    title = app?.name ?? win.id;
    subtitle = `${cls?.displayName ?? app?.classRef.name ?? ""} · ${win.id}`;
    accent = cls ? categoryColor(cls.category) : undefined;
    tabs = (
      <div role="tablist" aria-label="Properties" className="tabs tabs-border px-3" data-testid="props-tabs" onKeyDown={moveChoice}>
        {TABS.map((t, i) => (
          <button key={t.id} role="tab" type="button" aria-selected={tab === t.id} tabIndex={tabStop(i, TABS.findIndex((x) => x.id === tab))} data-testid={`props-tab-${t.id}`} className={`tab h-9 text-xs ${tab === t.id ? "tab-active" : "text-base-content/70"}`} onClick={() => api.getState().setPropsTab(t.id)}>
            {t.label}{t.id === "config" && cls?.properties?.length ? ` (${cls.properties.length})` : ""}{t.id === "ports" && app ? ` (${app.ports.length})` : ""}{t.id === "issues" && nIssues > 0 ? <span className="badge badge-error badge-xs ml-1">{nIssues}</span> : null}
          </button>
        ))}
      </div>
    );
    body = <ModuleBody id={win.id} tab={tab} />;
  } else if (win.kind === "cable") { title = "Cable"; subtitle = win.id; body = <CableBody id={win.id} api={api} assembly={assembly} />; }
  else if (win.kind === "tag") { title = `Link tag “${win.id}”`; body = <TagBody name={win.id} api={api} assembly={assembly} />; }
  else if (win.kind === "assembly") { title = "Assembly"; subtitle = assembly.metadata.name; body = <AssemblyBody assembly={assembly} />; }
  else if (win.kind === "shape") {
    const sh = (assembly.editor.shapes ?? []).find((x) => x.id === win.id);
    title = sh?.label || "Zone"; subtitle = `${sh?.kind ?? ""} · ${win.id}`;
    tabs = <ShapeProperties.Tabs tab={win.tab ?? "style"} onTab={(t) => api.getState().setPropsTab(t)} />;
    body = <ShapeProperties id={win.id} tab={win.tab ?? "style"} />;
  }

  return (
    <div
      ref={ref}
      role="dialog"
      aria-label={`Properties: ${title}`}
      data-testid="inspector"
      data-kind={win.kind}
      className="apl-props fixed z-40 flex flex-col overflow-hidden rounded-box border border-base-300 bg-base-100 shadow-sm"
      style={{ left: pos.x, top: pos.y, width: `min(${W}px, calc(100vw - 16px))`, maxHeight: `min(720px, calc(100vh - ${Math.round(pos.y)}px - 12px))` }}
    >
      <div className="flex cursor-move select-none items-center gap-2 border-b border-base-300 px-3 py-2" onPointerDown={drag} data-testid="props-header" style={accent ? { boxShadow: `inset 0 3px 0 ${accent}` } : undefined}>
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-sm font-semibold" data-testid="props-title">{title}</h2>
          {subtitle && <p className="truncate font-mono text-xs text-base-content/70">{subtitle}</p>}
        </div>
        <button type="button" className="btn btn-ghost btn-xs btn-square" aria-label="Close properties" data-testid="props-close" onClick={() => api.getState().closeProps()}><IconX size={14} /></button>
      </div>
      {tabs}
      <div className="scroll-cue min-h-0 flex-1 overflow-y-auto p-4" data-testid="props-body">{body}</div>
    </div>
  );
}
