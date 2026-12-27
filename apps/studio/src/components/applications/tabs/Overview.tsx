import { environmentLabel, hasNewerImage, moduleName, replicaLine, type AppDetailView, type ImageStatus } from "../../../features/applications/model";
import { onLinkClick, paths } from "../../../features/router";
import { DesignBadge, RuntimeBadge, ScrollTable, timeAgo } from "../common";
import { IconAlert } from "../../icons";
import { DOCS, DocsLink } from "../../chrome/DocsLink";
import { PublicAddress } from "../../deploy/PublicAddress";
import { OperationList } from "./Deployments";

function Card({ title, children, testId }: { title: string; children: React.ReactNode; testId: string }) {
  return (
    <section className="flex flex-col gap-2 rounded-box border border-base-300 bg-base-100 p-4" data-testid={testId}>
      <h2 className="text-sm font-semibold">{title}</h2>
      {children}
    </section>
  );
}

/** What the registry said last, and why it said nothing since. */
function ImageBuild({ i }: { i: ImageStatus }) {
  if (i.state === "newer") return <span className="font-medium">Newer build, found {timeAgo(i.newerSince ?? "")}</span>;
  return (
    <>
      {i.state === "newest" && <span>Newest, checked {timeAgo(i.checkedAt ?? "")}</span>}
      {i.problem && <span className="block max-w-prose whitespace-normal text-base-content/70">{i.state === "newest" ? "Not checked since. " : "Not checked. "}{i.problem}</span>}
    </>
  );
}

/** Where people outside the application reach it: the ports its gateways publish. */
function Addresses({ detail }: { detail: AppDetailView }) {
  // A control plane older than this Studio does not say.
  const open = ((detail.services as AppDetailView["services"] | undefined) ?? []).filter((s) => s.publishedPorts.length > 0);
  if (!open.length) return null;
  const first = open[0]!.address;
  return (
    <section className="flex flex-col gap-2" aria-labelledby="overview-addresses-title" data-testid="overview-addresses">
      <h2 id="overview-addresses-title" className="text-sm font-semibold">Addresses</h2>
      <ul className="divide-y divide-base-300 rounded-box border border-base-300">
        {open.flatMap((s) => s.publishedPorts.map((p) => (
          <li key={`${s.module}/${p.transport}/${p.port}`} className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 px-3 py-2 text-sm" data-testid="public-address">
            <PublicAddress address={s.address} port={p} />
            <span className="text-xs text-base-content/70">{moduleName(detail, s.module)}</span>
          </li>
        )))}
      </ul>
      <p className="text-xs text-base-content/70">Does an address not open? Your network has to know the way to {first}. <DocsLink href={DOCS.publicAddress}>Open an application to your network</DocsLink></p>
    </section>
  );
}

export function Overview({ detail, onPublish, publishReason }: { detail: AppDetailView; onPublish: () => void; publishReason: string | null }) {
  const a = detail.application;
  const d = a.deployment;
  return (
    <div className="flex flex-col gap-4" data-testid="tab-overview">
      <div className="grid gap-3 md:grid-cols-3">
        <Card title="Status" testId="card-status">
          <div className="flex items-center gap-2"><RuntimeBadge app={a} />{replicaLine(a) && <span className="text-sm" data-testid="overview-health">{replicaLine(a)}</span>}</div>
          <p className="text-xs text-base-content/70">{d.source === "none" ? "This browser cannot observe a cluster, so the runtime state is unknown." : `Observed ${timeAgo(d.observedAt)}${d.source === "mock" ? " from mock data, not a real cluster" : " from the cluster"}.`}</p>
          {d.stale && d.source !== "none" && <p role="status" className="flex w-fit items-start gap-1 rounded bg-warning/15 px-2 py-1 text-xs text-warning-content" data-testid="overview-stale"><span className="mt-1 shrink-0"><IconAlert size={12} /></span>Could not refresh; this is not shown as healthy.</p>}
          {d.deployedVersion != null && <p className="text-xs">Deployed from version {d.deployedVersion}</p>}
        </Card>
        <Card title="Design" testId="card-design">
          <div className="flex items-center gap-2"><DesignBadge app={a} /></div>
          <dl className="grid grid-cols-2 gap-1 text-xs">
            <dt className="text-base-content/70">Draft</dt><dd>{a.design.draftVersion != null ? `version ${a.design.draftVersion}` : "none"}</dd>
            <dt className="text-base-content/70">Published</dt><dd>{a.design.publishedVersion != null ? `version ${a.design.publishedVersion}` : "nothing yet"}</dd>
            <dt className="text-base-content/70">Problems</dt><dd>{a.design.validationErrors}</dd>
          </dl>
          <div className="mt-auto flex gap-2">
            <a href={paths.application(a.name, "designer")} onClick={onLinkClick} className="btn btn-xs btn-primary" data-testid="overview-open-designer">Open designer</a>
            <button type="button" className="btn btn-xs" onClick={onPublish} data-testid="overview-publish" disabled={a.design.draftVersion == null || !!publishReason} title={publishReason ?? undefined}>Publish…</button>
          </div>
        </Card>
        <Card title="Where it runs" testId="card-where">
          <dl className="grid grid-cols-2 gap-1 text-xs">
            <dt className="text-base-content/70">Organization</dt><dd>{a.project.organizationSlug}</dd>
            <dt className="text-base-content/70">Project</dt><dd>{a.project.name}</dd>
            <dt className="text-base-content/70">Environment</dt><dd>{a.environment ? environmentLabel(a.environment) : "—"}</dd>
            <dt className="text-base-content/70">Cluster project</dt><dd>{a.environment?.incusProject ?? "—"}</dd>
          </dl>
        </Card>
      </div>
      <Addresses detail={detail} />
      <section className="flex flex-col gap-2" aria-label="Modules">
        <h2 className="text-sm font-semibold">Modules</h2>
        {detail.modules.length === 0 ? (
          <p className="rounded-box border border-dashed border-base-300 px-4 py-6 text-center text-xs text-base-content/60" data-testid="overview-no-modules">{d.status === "not-deployed" ? "Nothing is deployed. Publish a version and deploy it to see its modules here." : "No module instances are known."}</p>
        ) : (
          <ScrollTable label="Modules">
            <table className="table table-sm" data-testid="overview-modules">
              <thead><tr><th>Module</th><th>Availability</th><th>Replicas</th><th>Healthy</th></tr></thead>
              <tbody>{detail.modules.map((x) => (
                <tr key={x.module}><td className="font-medium">{moduleName(detail, x.module)}</td><td>{x.availability}</td><td>{x.replicas}</td><td>{x.instances.filter((i) => !i.unhealthy && i.status.toLowerCase() === "running").length}/{x.instances.length}</td></tr>
              ))}</tbody>
            </table>
          </ScrollTable>
        )}
      </section>
      {d.images.length > 0 && (
        <section className="flex flex-col gap-2" aria-label="Images">
          <h2 className="text-sm font-semibold">Images</h2>
          {hasNewerImage(a) && <p className="text-xs text-base-content/70">A newer build does not run by itself. Take it in the designer, then publish and deploy. <DocsLink href={DOCS.newerImage}>Take a newer image</DocsLink></p>}
          <ScrollTable label="Images">
            <table className="table table-sm" data-testid="overview-images">
              <thead><tr><th>Image</th><th>Build</th><th>Modules</th></tr></thead>
              <tbody>{d.images.map((i) => (
                <tr key={`${i.image} ${i.modules.join(" ")}`} data-testid="image-row" data-state={i.state}><td className="min-w-36 font-mono text-xs wrap-anywhere">{i.image}</td><td className="min-w-44"><ImageBuild i={i} /></td><td>{i.modules.map((m) => moduleName(detail, m)).join(", ")}</td></tr>
              ))}</tbody>
            </table>
          </ScrollTable>
        </section>
      )}
      <section className="flex flex-col gap-2" aria-label="Recent operations">
        <h2 className="text-sm font-semibold">Recent operations</h2>
        <OperationList operations={detail.operations.slice(0, 5)} deployedVersion={d.deployedVersion ?? null} />
      </section>
    </div>
  );
}
