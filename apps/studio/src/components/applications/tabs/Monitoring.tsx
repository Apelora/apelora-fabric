import { useEffect, useState } from "react";

import { useBackend } from "../../../features/applications/backend";
import { KIND_ACTION, KIND_LABEL, filesOf, unavailableReason, useSessions } from "../../../features/sessions/sessions";
import { eventLabel, moduleName, outcomeLabel, type AppDetailView, type AuditItem } from "../../../features/applications/model";
import { ScrollTable, timeAgo } from "../common";

export function Monitoring({ detail }: { detail: AppDetailView }) {
  const backend = useBackend((s) => s.backend);
  const [events, setEvents] = useState<AuditItem[] | null>(null);
  const [eventsError, setEventsError] = useState<string | null>(null);
  const name = detail.application.name;
  useEffect(() => {
    let live = true;
    backend.events(name).then((e) => { if (live) setEvents(e); }, (e: unknown) => { if (live) setEventsError(e instanceof Error ? e.message : String(e)); });
    return () => { live = false; };
  }, [backend, name, detail.operations.length]);
  const access = useSessions((s) => s.app === name && s.access?.observed ? s.access : null);
  const openSession = useSessions((s) => s.open);
  const openFiles = useSessions((s) => s.openFiles);
  const d = detail.application.deployment;
  const rows = detail.modules.flatMap((a) => a.instances.map((i) => ({ module: a.module, ...i })));
  return (
    <div className="flex flex-col gap-6" data-testid="tab-monitoring">
      <p className="text-xs text-base-content/70" data-testid="observed-at">
        {d.source === "none" ? "This browser cannot observe a cluster; nothing is monitored." : `Observed ${timeAgo(d.observedAt)}${d.source === "mock" ? " from mock data, not a real cluster" : " from the cluster"}.`}
      </p>
      {d.stale && d.source !== "none" && <div role="status" className="rounded-box border border-warning/50 bg-warning/10 px-3 py-2 text-xs" data-testid="monitoring-stale">The control plane could not observe the cluster. The table below is the last known state and is not current.</div>}
      <section className="flex flex-col gap-2">
        <h2 className="text-sm font-semibold">Replicas</h2>
        {rows.length === 0 ? (
          <p className="rounded-box border border-dashed border-base-300 px-4 py-6 text-center text-xs text-base-content/70" data-testid="no-replicas">No instances are known for this application.</p>
        ) : (
          <ScrollTable label="Replicas">
            <table className="table table-sm" data-testid="replica-table">
              <thead><tr><th>Module</th><th>Instance</th><th>Status</th><th>Location</th><th>Health</th>{backend.kind === "api" && <th>Access</th>}</tr></thead>
              <tbody>{rows.map((r) => {
                const instance = access?.items.find((i) => i.instance === r.instance && i.module === r.module);
                // Where a terminal is refused, its reason stands under the terminal's button.
                const files = access && instance ? filesOf(name, access, instance) : null;
                return (
                  <tr key={r.instance} className={r.unhealthy ? "bg-warning/10" : ""} data-testid="replica-row" data-unhealthy={r.unhealthy}>
                    <td>{moduleName(detail, r.module)}</td><td className="font-mono text-xs">{r.instance}</td><td>{r.status}</td><td>{r.location || "—"}</td><td>{r.unhealthy ? "Unhealthy" : "Healthy"}</td>
                    {backend.kind === "api" && (
                      <td>
                        <div className="flex flex-wrap gap-1">
                          {instance?.kinds.map((k) => {
                            const reason = unavailableReason(instance, k);
                            return (
                              <span key={k.kind} className="inline-flex flex-col">
                                <button
                                  type="button"
                                  className="btn btn-xs shadow-none"
                                  disabled={!!reason}
                                  title={reason}
                                  aria-describedby={!reason ? undefined : `why-${r.instance}-${k.kind}`}
                                  onClick={() => openSession({ app: name, instance: r.instance, module: r.module, kind: k.kind, approvalRequired: k.approvalRequired })}
                                  data-testid={`open-${k.kind}`}
                                >
                                  {KIND_ACTION[k.kind]}{!reason && k.approvalRequired ? " · needs approval" : ""}
                                </button>
                                {reason && <span id={`why-${r.instance}-${k.kind}`} className="max-w-48 text-xs text-base-content/70" data-testid={`why-${k.kind}`}>{KIND_LABEL[k.kind]}: {reason}</span>}
                              </span>
                            );
                          })}
                          {files && !files.reason && (
                            <button type="button" className="btn btn-xs shadow-none" onClick={() => openFiles(files.target)} data-testid="copy-file">
                              Copy a file{files.target.approvalRequired ? " · needs approval" : ""}
                            </button>
                          )}
                        </div>
                      </td>
                    )}
                  </tr>
                );
              })}</tbody>
            </table>
          </ScrollTable>
        )}
      </section>
      <section className="flex flex-col gap-2">
        <h2 className="text-sm font-semibold">Recent events</h2>
        {eventsError ? <p role="alert" className="text-xs text-error">{eventsError}</p> : events === null ? <p className="text-xs text-base-content/70">Loading…</p> : events.length === 0 ? (
          <p className="text-xs text-base-content/70" data-testid="no-events">No events recorded.</p>
        ) : (
          <ul className="flex flex-col gap-1 text-xs" data-testid="events">{events.slice(0, 20).map((e) => <li key={e.id} className="flex flex-wrap gap-2"><span className="text-base-content/70">{timeAgo(e.at)}</span><span className="font-medium" title={e.action} data-testid="event-label">{eventLabel(e.action)}</span><span>{outcomeLabel(e.outcome)}</span><span className="text-base-content/70">{e.actorName ?? e.actor}</span></li>)}</ul>
        )}
      </section>
      <p className="rounded-box border border-dashed border-base-300 px-4 py-3 text-xs text-base-content/70" data-testid="no-metrics">CPU, memory and network metrics are not collected yet. This page shows instance status and health only.</p>
    </div>
  );
}
