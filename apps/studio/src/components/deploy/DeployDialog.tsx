import { useEffect, useMemo, useRef, useState } from "react";

import { ApiRequestError, followJob, followOperation, newIdempotencyKey, type Job, type OperationDto, type Plan, type PlanAction, type QuotaCheck, type SectorChoices } from "@apelora/api-client";
import { lookupClass } from "@apelora/module-catalog";
import { whatRuns } from "../../features/catalog/runs";
import { followed, useNewestBuild } from "../../features/catalog/newerBuild";
import { appliedSettings, budgetIssues, compileNetwork, effectiveValue, type ApplicationAssembly, type ModuleClass, deploymentModules, publishedPorts, serviceEnvName, usedCustomClasses, validateProperty, withSetup, type NetworkPlan, type PublishedPort } from "@apelora/assembly-model";

import { useBackend } from "../../features/applications/backend";
import { useStudioApi } from "../../features/editor/context";
import { client, messageOf, writeToken } from "../../features/deploy/api";
import { useLive } from "../../features/deploy/live";
import { DOCS, DocsLink } from "../chrome/DocsLink";
import { NeededSecrets, useSecrets, type NeededSecret } from "../applications/Secrets";

type Step =
  | { kind: "connecting" }
  | { kind: "unreachable" }
  | { kind: "sign-in"; message: string }
  | { kind: "not-allowed"; message: string }
  | { kind: "configure" }
  | { kind: "review"; plan: Plan }
  | { kind: "applying"; plan: Plan; jobs: { instance: string; action: PlanAction; job?: Job }[]; revision: number; update?: OperationDto };

const ACTION: Record<PlanAction, { label: string; tone: string }> = {
  create: { label: "Create", tone: "status-success" },
  keep: { label: "Keep", tone: "status-neutral" },
  resize: { label: "Resize", tone: "status-info" },
  install: { label: "Install packages", tone: "status-info" },
  replace: { label: "Replace", tone: "status-info" },
  rebuild: { label: "Rebuild", tone: "status-warning" },
  remove: { label: "Remove", tone: "status-warning" },
  conflict: { label: "Conflict", tone: "status-error" },
};
const NAME = /^[a-z](?:[a-z0-9-]{0,38}[a-z0-9])?$/;

/** Deploying one published version of a named application into the environment's project: the only way to deploy, started from the Applications list. */
export interface DeployTarget {
  application: string;
  version: number;
  /** The Incus project of the application's environment. */
  project: string;
  assembly: ApplicationAssembly;
  /** Whether this person may change the design: only then can they ask a registry for a newer image. */
  mayDesign: boolean;
}

export function DeployDialog({ open, onClose, target, onDone }: { open: boolean; onClose: () => void; target: DeployTarget; onDone?: () => void }) {
  const api = useStudioApi();
  const ref = useRef<HTMLDialogElement>(null);
  const [step, setStep] = useState<Step>({ kind: "connecting" });
  const [token, setToken] = useState("");
  const [appName, setAppName] = useState("");
  const [project, setProject] = useState("");
  // Where the deployment goes (ADR 0018): offered only when there is more than the home sector.
  const [sectors, setSectors] = useState<SectorChoices | null>(null);
  const [sector, setSector] = useState("");
  const [removeMissing, setRemoveMissing] = useState(false);
  // A rebuilt singleton or stateful module is down meanwhile: asked for every new preview.
  const [confirmDisruption, setConfirmDisruption] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [setup, setSetup] = useState<Record<string, Record<string, string>>>({});
  const live = useLive();

  const current = () => withSetup(target.assembly, setup);
  const assembly = open ? current() : null;
  const split = useMemo(() => (assembly ? deploymentModules(assembly, lookupClass, project || "apelora") : { deployable: [], designOnly: [] }), [assembly, project]);
  // Asked only where the answer reaches something that runs: not for design-only modules, and not for
  // the name of a secret that the module's image never gets.
  const setupFields = useMemo(() => (open ? target.assembly.spec.modules.flatMap((m) => {
    const cls = lookupClass(m.classRef.name, m.classRef.version);
    if (!cls?.runtime) return [];
    const applied = appliedSettings(cls);
    return (cls.properties ?? []).filter((p) => p.supply === "deploy" && (p.type !== "secret" || applied.has(p.id))).map((prop) => ({ moduleId: m.id, moduleName: m.name, prop, initial: effectiveValue(prop, m.config) }));
  }) : []), [open, target]);
  const needed = useMemo(() => {
    const by = new Map<string, NeededSecret>();
    for (const d of split.deployable) for (const s of d.spec.secrets ?? []) {
      const n = by.get(s.secret) ?? { name: s.secret, modules: [] };
      n.modules.push(d.name);
      by.set(s.secret, n);
    }
    return [...by.values()];
  }, [split]);
  const secrets = useSecrets(target.application, open && step.kind === "configure" && needed.length > 0);
  const classOf = (module: string) => { const m = assembly?.spec.modules.find((x) => x.id === module); return m && lookupClass(m.classRef.name, m.classRef.version); };
  const overBudget = assembly ? budgetIssues(assembly, lookupClass) : [];

  const connect = async () => {
    setStep({ kind: "connecting" });
    setError(null);
    try {
      await client.get("health");
    } catch {
      setStep({ kind: "unreachable" });
      return;
    }
    try {
      await client.get("whoami");
      // The server decides who may deploy this application; people and services have no platform-wide "deploy".
      setProject(target.project);
      // Older servers, or a refusal here, leave the choice out: the server then keeps the application where it is.
      const choices = await client.request("application_sectors", { params: { name: target.application }, query: { project: target.project } }).catch(() => null);
      setSectors(choices);
      setSector(choices?.current ?? "");
      setStep({ kind: "configure" });
    } catch (e) {
      // A session that ended is asked for on top of the page (`ConnectDialog`); this goes on after it.
      if (useBackend.getState().ended) return;
      if (e instanceof ApiRequestError && e.unauthenticated) setStep({ kind: "sign-in", message: e.message });
      else setStep({ kind: "not-allowed", message: messageOf(e) });
    }
  };

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      d.showModal();
      setAppName(target.application);
      setSetup({});
      setRemoveMissing(false);
      void connect();
    }
    if (!open && d.open) d.close();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- runs when the dialog opens
  }, [open]);

  const ended = useBackend((s) => s.ended);
  const waited = useRef(false);
  useEffect(() => {
    const back = waited.current && !ended;
    waited.current = ended;
    if (!open || !back) return;
    if (step.kind === "connecting") void connect();
    else setError(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- runs when the session ends and is back
  }, [ended]);

  const desired = () => split.deployable.map((d) => ({ module: d.module, spec: d.spec, replicas: d.replicas, availability: d.availability, internet: d.internet, guestOs: d.guestOs, readiness: d.readiness, ...(d.dnsResolver ? { dnsResolver: true } : {}) }));
  /** The design's connections between modules that are deployed (rules for the server). */
  const connections = () => {
    const deployed = new Set(split.deployable.map((d) => d.module));
    return compileNetwork(current(), appName, lookupClass).intents
      .filter((i) => deployed.has(i.from) && deployed.has(i.to))
      .map((i) => ({ from: i.from, to: i.to, transport: i.transport, port: i.number }));
  };
  // A gateway in the design stands for the outside world: what it connects to is published.
  const published = () => {
    const a = current();
    const gateways = new Set(a.spec.modules.filter((x) => x.classRef.name === "gateway").map((x) => x.id));
    return publishedPorts(compileNetwork(a, appName, lookupClass), gateways, new Set(split.deployable.map((d) => d.module)));
  };

  const preview = async () => {
    for (const f of setupFields) {
      const raw = setup[f.moduleId]?.[f.prop.id] ?? (f.initial === undefined || f.initial === "" ? "" : String(f.initial));
      const problem = validateProperty(f.prop, raw === "" ? undefined : raw);
      if (problem) { setError(`${f.moduleName}: ${problem.message}`); return; }
    }
    if (overBudget[0]) { setError(overBudget[0].message); return; }
    const missing = needed.find((n) => secrets.list && !secrets.list.items.some((i) => i.name === n.name));
    if (missing) {
      setError(`Set the secret ${missing.name} first: ${missing.modules.join(", ")} cannot start without it.`);
      ref.current?.querySelector<HTMLElement>("[data-testid=deploy-secret][data-set=false] button")?.focus();
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const plan = await client.request("plan_application", { params: { name: appName }, body: { project, ...chosen, modules: desired(), connections: connections(), published: published() } });
      setConfirmDisruption(false);
      setStep({ kind: "review", plan });
    } catch (e) {
      setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };

  const apply = async (plan: Plan) => {
    setBusy(true);
    setError(null);
    try {
      const base = current();
      const used = usedCustomClasses(base, lookupClass);
      const document = { ...base, ...(used.length ? { catalog: { classes: used } } : {}) };
      const res = await client.request("deploy_application", {
        params: { name: appName },
        body: { project, ...chosen, document, modules: desired(), connections: connections(), published: published(), removeMissing, confirmDisruption, version: target.version },
        idempotencyKey: newIdempotencyKey(),
      });
      const jobs = res.jobs.map((j) => ({ instance: j.instance, action: j.action }));
      setStep({ kind: "applying", plan: res.plan, jobs, revision: res.revision });
      live.watch(appName, project);
      const watching: Promise<unknown>[] = res.jobs.map((j, i) =>
        followJob(client, j.jobId, (job) =>
          setStep((s) => (s.kind === "applying" ? { ...s, jobs: s.jobs.map((x, k) => (k === i ? { ...x, job } : x)) } : s)),
        ),
      );
      // Replaced replicas go one at a time in a rolling update: followed until it ends.
      const update = res.operation
        ? followOperation(client, appName, res.operation, (op) => setStep((s) => (s.kind === "applying" ? { ...s, update: op } : s)))
        : null;
      if (update) watching.push(update);
      await Promise.all(watching);
      await live.refresh();
      const stopped = update ? await update : null;
      if (stopped && stopped.state !== "succeeded") api.getState().toast("error", `The update of ${appName} stopped: ${stopped.error ?? stopped.state}`);
      else api.getState().toast("success", `Deployed version ${target.version} of ${appName}`);
      onDone?.();
    } catch (e) {
      setError(messageOf(e));
      if (plan) setStep({ kind: "review", plan });
    } finally {
      setBusy(false);
    }
  };

  const changes = (plan: Plan) => plan.items.filter((i) => i.action === "create" || i.action === "resize" || i.action === "install" || i.action === "replace" || i.action === "rebuild" || (i.action === "remove" && removeMissing)).length;
  const rebuilt = (plan: Plan) => plan.items.filter((i) => i.action === "rebuild").map((i) => nameOf(i.module));
  // The server speaks of modules by id; people know them by the names they gave.
  const nameOf = (module: string) => assembly?.spec.modules.find((m) => m.id === module)?.name ?? module;
  const named = (text: string) => text.replace(/[a-z0-9]+(?:-[a-z0-9]+)*-\d+/g, nameOf);
  const conflicts = (plan: Plan) => plan.items.some((i) => i.action === "conflict");
  const overQuota = (plan: Plan) => plan.quota?.allowed === false;
  const sectorShown = !!sectors && (sectors.items.length > 1 || sectors.items.some((i) => i.name === sector && !i.home));
  const chosen = sectorShown ? { sector } : {};
  const nameError = appName && !NAME.test(appName) ? "Lowercase letters, digits and hyphens, starting with a letter (at most 40)." : null;

  return (
    <dialog ref={ref} className="modal" aria-labelledby="deploy-title" onCancel={(e) => { e.preventDefault(); onClose(); }} data-testid="deploy-dialog">
      <div className="modal-box flex max-w-2xl flex-col gap-4">
        <h3 id="deploy-title" className="font-semibold">Deploy version {target.version} of {target.application}</h3>

        {step.kind === "connecting" && <p className="text-sm text-base-content/70">Connecting to the control plane…</p>}

        {step.kind === "unreachable" && (
          <div className="flex flex-col gap-2 text-sm" data-testid="deploy-unreachable">
            <p>The Apelora control plane is not reachable, so this design stays design-only.</p>
            <p className="text-base-content/70">Ask whoever runs Apelora to start it, then try again. <DocsLink href={DOCS.tryIt}>Run one on your own computer</DocsLink></p>
            <div className="modal-action mt-0">
              <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Close</button>
              <button type="button" className="btn btn-sm btn-primary" onClick={() => void connect()}>Try again</button>
            </div>
          </div>
        )}

        {step.kind === "sign-in" && (
          <form className="flex flex-col gap-3 text-sm" data-testid="deploy-sign-in" onSubmit={(e) => { e.preventDefault(); writeToken(token.trim()); setToken(""); void connect(); }}>
            <p>{step.message} Ask an administrator for a token with the operator role. It is kept only for this browser tab.</p>
            <label className="flex flex-col gap-1">
              <span>API token</span>
              <input type="password" className="input input-sm w-full font-mono" autoComplete="off" spellCheck={false} value={token} onChange={(e) => setToken(e.target.value)} data-testid="deploy-token" />
            </label>
            <div className="modal-action mt-0">
              <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Cancel</button>
              <button type="submit" className="btn btn-sm btn-primary" disabled={!token.trim()}>Sign in</button>
            </div>
          </form>
        )}

        {step.kind === "not-allowed" && (
          <div className="flex flex-col gap-2 text-sm" data-testid="deploy-not-allowed">
            <p>{step.message}</p>
            <div className="modal-action mt-0"><button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Close</button></div>
          </div>
        )}

        {step.kind === "configure" && (
          <form className="flex flex-col gap-3 text-sm" onSubmit={(e) => { e.preventDefault(); void preview(); }}>
            <div className="flex flex-wrap gap-3">
              <p className="basis-full text-base-content/70">
                Runs in project <strong className="font-medium text-base-content" data-testid="deploy-project">{project}</strong>. {nameError
                  ? <span role="alert" className="text-error" data-testid="deploy-app">{appName}: {nameError}</span>
                  : <>Instances are named <span className="font-mono text-xs" data-testid="deploy-app">{appName}</span>, the module and a number.</>}
              </p>
              {sectorShown && sectors && (
                <label className="flex flex-col gap-1">
                  <span>Sector</span>
                  <select className="select select-sm w-48" value={sector} disabled={sectors.fixed} onChange={(e) => setSector(e.target.value)} aria-describedby="deploy-sector-hint" data-testid="deploy-sector">
                    {sectors.items.map((i) => <option key={i.name} value={i.name}>{i.name}{i.site === i.name ? "" : ` · ${i.site}`}{i.home ? " (home)" : ""}</option>)}
                  </select>
                  <span id="deploy-sector-hint" className="text-xs text-base-content/60">{sectors.fixed ? "Stays where it was first deployed." : "The Incus cluster it runs in. Fixed after the first deployment."}</span>
                </label>
              )}
            </div>
            {setupFields.length > 0 && (
              <fieldset className="flex flex-col gap-2" data-testid="deploy-setup">
                <legend className="text-xs font-semibold">Setup</legend>
                <p className="text-xs text-base-content/60">Names, public addresses and the names of secrets for this deployment. A secret field takes a name, never the secret itself.</p>
                {setupFields.map((f) => {
                  const shown = setup[f.moduleId]?.[f.prop.id] ?? (f.initial === undefined ? "" : String(f.initial));
                  return (
                    <label key={`${f.moduleId}-${f.prop.id}`} className="flex flex-col gap-1">
                      <span>{f.moduleName} · {f.prop.label}</span>
                      <input className={`input input-sm w-full ${f.prop.type === "secret" ? "font-mono" : ""}`} autoComplete="off" spellCheck={false} data-testid={`deploy-setup-${f.moduleId}-${f.prop.id}`} value={shown}
                        onChange={(e) => setSetup((s) => ({ ...s, [f.moduleId]: { ...s[f.moduleId], [f.prop.id]: e.target.value } }))} />
                      {f.prop.description && <span className="text-xs text-base-content/70">{f.prop.description}</span>}
                    </label>
                  );
                })}
              </fieldset>
            )}
            {needed.length > 0 && secrets.list && <NeededSecrets application={target.application} needed={needed} list={secrets.list} reload={secrets.reload} />}
            {overBudget.map((p) => <p key={p.message} role="alert" className="text-error" data-testid="deploy-budget">{p.message}</p>)}
            <ul className="divide-y divide-base-300 rounded-box border border-base-300" data-testid="deploy-modules">
              {split.deployable.map((d) => (
                <li key={d.module} className="flex items-center justify-between gap-3 px-3 py-2" data-testid="deploy-deployable">
                  <span className="font-medium">{d.name}{d.replicas > 1 && <span className="ml-2 text-xs font-normal text-base-content/60" data-testid="deploy-replicas">× {d.replicas} replicas</span>}<span className="ml-2 text-xs font-normal text-base-content/60" data-testid="deploy-resources">{d.resources.cpu} CPU · {d.resources.memoryMiB} MiB{d.replicas > 1 ? " each" : ""}</span>{d.liveMigration && <span className="block text-xs font-normal text-base-content/60" data-testid="deploy-live-migration">Keeps running when moved</span>}{d.readiness && <span className="block text-xs font-normal text-base-content/60" data-testid="deploy-readiness">Ready when <code>{d.readiness.command.join(" ")}</code> exits 0</span>}{!!d.spec.packages?.length && <span className="block text-xs font-normal text-base-content/60" data-testid="deploy-packages">Installs {d.spec.packages.join(", ")}{d.internet === "none" ? ". Its Internet access is None, so they cannot be downloaded: set it to Web and DNS in the module's properties" : ""}</span>}{d.volumes.length > 0 && <span className="block text-xs font-normal text-base-content/60" data-testid="deploy-volumes">Keeps {d.volumes.map((v) => `${v.name} (${v.class === "data-replicated" ? "shared, " : ""}${v.sizeMiB >= 1024 && v.sizeMiB % 1024 === 0 ? `${v.sizeMiB / 1024} GiB` : `${v.sizeMiB} MiB`}) at ${v.path}`).join(", ")}{d.volumes.every((v) => v.class === "data-replicated") ? ". Restarts on another server after its server fails and is fenced." : ""}</span>}</span>
                  <span className="flex min-w-0 flex-col items-end">
                    <span className="max-w-full truncate font-mono text-xs text-base-content/60">{d.spec.source.alias}</span>
                    {target.mayDesign && <NewerBuild cls={classOf(d.module)} />}
                  </span>
                </li>
              ))}
              {split.designOnly.map((d) => whatRuns(classOf(d.module)) === "network" ? (
                <li key={d.module} className="flex items-center justify-between gap-3 px-3 py-2" data-testid="deploy-network-module">
                  <span className="font-medium">{d.name}</span>
                  <span className="text-xs text-base-content/70">{classOf(d.module)?.id === "gateway" ? "Opens the ports it is cabled to; runs nothing itself" : "Part of the application's network; runs nothing itself"}</span>
                </li>
              ) : (
                <li key={d.module} className="flex items-center justify-between gap-3 px-3 py-2 text-base-content/60" data-testid="deploy-design-only">
                  <span>{d.name}</span>
                  <span className="text-xs">Design only: {d.reason.replace(/^.+? is design-only: /, "")}</span>
                </li>
              ))}
            </ul>
            {error && <p role="alert" className="text-error" data-testid="deploy-error">{error}</p>}
            <div className="modal-action mt-0">
              <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>Cancel</button>
              <button type="submit" className="btn btn-sm btn-primary" disabled={busy || !!nameError || !appName || split.deployable.length === 0 || overBudget.length > 0} data-testid="deploy-preview">
                {busy ? "Checking…" : `Preview changes (${split.deployable.length} deployable)`}
              </button>
            </div>
          </form>
        )}

        {step.kind === "review" && (
          <div className="flex flex-col gap-3 text-sm">
            <p className="text-base-content/70">What deploying <strong className="font-mono">{appName}</strong> to <strong>{project}</strong>{sectorShown && <> in sector <strong data-testid="deploy-review-sector">{sector}</strong></>} changes. Nothing has changed yet.</p>
            <PlanTable nameOf={nameOf} plan={step.plan} removeMissing={removeMissing} />
            <NetworkRules plan={compileNetwork(current(), appName, lookupClass)} enforced={!step.plan.warnings.some((w) => w.includes("not enforced"))} published={published()} />
            {/* The box below asks about the stop itself, so the plan's sentence for API callers is left out. */}
            {step.plan.warnings.filter((w) => !w.includes("confirmDisruption")).map((w) => <p key={w} className="flex items-start gap-2" role="note"><span className="status status-warning mt-2 shrink-0" aria-hidden="true" />{named(w)}</p>)}
            {step.plan.items.some((i) => i.action === "remove") && (
              <label className="flex min-h-6 items-center gap-2">
                <input type="checkbox" className="checkbox checkbox-sm" checked={removeMissing} onChange={(e) => setRemoveMissing(e.target.checked)} data-testid="deploy-remove-missing" />
                <span>Also delete the instances no longer in the design</span>
              </label>
            )}
            {rebuilt(step.plan).length > 0 && (
              <label className="flex min-h-6 items-start gap-2">
                <input type="checkbox" className="checkbox checkbox-sm mt-1" checked={confirmDisruption} onChange={(e) => setConfirmDisruption(e.target.checked)} data-testid="deploy-confirm-disruption" />
                <span>Stop {rebuilt(step.plan).join(", ")} while {rebuilt(step.plan).length === 1 ? "it is" : "they are"} {step.plan.items.some((i) => i.action === "rebuild" && !restartsOnly(i)) ? "rebuilt" : "updated"}. {rebuilt(step.plan).length === 1 ? "Its" : "Their"} clients lose service meanwhile; data on volumes is kept.</span>
              </label>
            )}
            {step.plan.quota && <QuotaReview quota={step.plan.quota} />}
            {conflicts(step.plan) && <p role="alert" className="text-error" data-testid="deploy-conflicts">Resolve the conflicts first: rename the module or the application. Nothing is deployed while any remain.</p>}
            {error && <p role="alert" className="text-error" data-testid="deploy-error">{error}</p>}
            <div className="modal-action mt-0">
              <button type="button" className="btn btn-sm btn-ghost" onClick={() => setStep({ kind: "configure" })}>Back</button>
              <button type="button" className="btn btn-sm btn-primary" disabled={busy || conflicts(step.plan) || overQuota(step.plan) || (rebuilt(step.plan).length > 0 && !confirmDisruption)} onClick={() => void apply(step.plan)} data-testid="deploy-apply">
                {busy ? "Deploying…" : changes(step.plan) ? `Deploy ${changes(step.plan)} change${changes(step.plan) === 1 ? "" : "s"}` : `Record version ${target.version} as deployed`}
              </button>
            </div>
          </div>
        )}

        {step.kind === "applying" && (
          <div className="flex flex-col gap-3 text-sm" data-testid="deploy-progress">
            <p className="text-base-content/70">Revision {step.revision} saved. The canvas shows each module's state while this design is open.</p>
            {step.update && <UpdateProgress op={step.update} replaced={step.plan.items.filter((i) => i.action === "replace").length} rebuilt={step.plan.items.filter((i) => i.action === "rebuild").length} newDisk={step.plan.items.some((i) => i.action === "rebuild" && !restartsOnly(i))} />}
            {step.jobs.length === 0 && !step.update ? <p>Nothing to change.</p> : step.jobs.length > 0 && (
              <ul className="divide-y divide-base-300 rounded-box border border-base-300">
                {step.jobs.map((j) => (
                  <li key={j.instance} className="flex flex-wrap items-center justify-between gap-2 px-3 py-2" data-testid="deploy-job">
                    <span><span className="font-mono">{j.instance}</span> · {ACTION[j.action].label}</span>
                    <span className={j.job?.status === "failed" ? "text-error" : "text-base-content/70"}>
                      {j.job ? `${j.job.status}${j.job.attempts > 1 ? ` (attempt ${j.job.attempts})` : ""}${j.job.lastError ? `: ${j.job.lastError}` : ""}` : "queued"}
                    </span>
                  </li>
                ))}
              </ul>
            )}
            {error && <p role="alert" className="text-error">{error}</p>}
            <div className="modal-action mt-0"><button type="button" className="btn btn-sm" onClick={onClose} data-testid="deploy-done">Close</button></div>
          </div>
        )}
      </div>
    </dialog>
  );
}

/** Says that the registry has a newer build than this version of the design deploys. Not a reason to stop: the version is what was tested. */
function NewerBuild({ cls }: { cls: ModuleClass | undefined }) {
  const image = followed(cls);
  return useNewestBuild(image)?.kind === "newer" ? <span className="text-xs" data-testid="deploy-newer-build">A newer {image!.tag} is available</span> : null;
}

/** The connections the design declares, as allow rules by service name, and whether they are enforced. */
function NetworkRules({ plan, enforced, published }: { plan: NetworkPlan; enforced: boolean; published: PublishedPort[] }) {
  if (!plan.intents.length) return null;
  return (
    <details className="rounded-box border border-base-300 px-3 py-2" data-testid="network-rules">
      <summary className="min-h-6 cursor-pointer py-1">Connections in this design ({plan.intents.length})</summary>
      <p className="mt-2 text-xs text-base-content/60">
        Each consumer finds its provider's address in the variable at the end of its line (<DocsLink href={DOCS.namesInside}>names inside an application</DocsLink>).{" "}
        {enforced
          ? "Each cable allows one service; everything else between the application's instances is rejected. Only cables between deployed modules apply."
          : "Each cable allows one service, by name. The control plane does not enforce them: instances share the project's network."}
      </p>
      <ul className="mt-2 flex flex-col gap-1 font-mono text-xs">
        {plan.intents.map((i) => (
          <li key={i.id} data-testid="network-rule">{i.from} → {i.service} · {i.protocol} {i.number ?? "any"}/{i.transport} <span className="text-base-content/60">· ${serviceEnvName(i.to)}</span></li>
        ))}
      </ul>
      {published.length > 0 && (
        <>
          <p className="mt-2 text-xs text-base-content/60">Reachable from outside the application (connected from a gateway):</p>
          <ul className="mt-1 flex flex-col gap-1 font-mono text-xs">
            {published.map((p) => <li key={`${p.module}/${p.port}`} data-testid="published-port">{p.module} · {p.port}/{p.transport}</li>)}
          </ul>
        </>
      )}
      {plan.warnings.map((w) => <p key={w} className="mt-2 text-xs">{w}</p>)}
    </details>
  );
}

/** Another image makes a new disk; other settings or secrets only need a restart. */
const restartsOnly = (i: Plan["items"][number]) => i.action === "rebuild" && !!i.outdated?.length && !i.outdated.includes("image");
const label = (i: Plan["items"][number]) => (restartsOnly(i) ? "Update and restart" : ACTION[i.action].label);

/** An outdated instance that deploying keeps as it is (a replaced one is the change itself). */
const kept = (i: Plan["items"][number]) => !!i.outdated?.length && i.action !== "replace" && i.action !== "rebuild";

/** An update's progress: replaced replicas (create, healthy, drain, remove) and rebuilt instances, one at a time. */
function UpdateProgress({ op, replaced, rebuilt, newDisk }: { op: OperationDto; replaced: number; rebuilt: number; newDisk: boolean }) {
  const total = replaced + rebuilt;
  const s = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;
  const what = [replaced && `${s(replaced, "replica", "replicas")} replaced, each healthy before the one it replaced was removed`, rebuilt && `${s(rebuilt, "instance", "instances")} ${newDisk ? "rebuilt" : "updated and restarted"}`].filter(Boolean).join("; ");
  const text = op.state === "succeeded" ? `${what.charAt(0).toUpperCase()}${what.slice(1)}.`
    : op.state === "failed" ? `Update stopped: ${op.error ?? "see the application's operations"}`
    : op.state === "cancelled" ? "Update cancelled; what was not updated yet keeps running."
    : rebuilt && !replaced ? `${newDisk ? "Rebuilding" : "Updating and restarting"} ${s(rebuilt, "instance", "instances")} one at a time.`
    : `Updating ${s(total, "instance", "instances")} one at a time: ${op.stepsDone} of ${op.stepsTotal} steps done.`;
  return (
    <p className={op.state === "failed" ? "text-error" : "text-base-content/70"} role={op.state === "failed" ? "alert" : undefined} data-testid="deploy-update" data-state={op.state}>
      <span className={`status ${op.state === "failed" ? "status-error" : op.state === "succeeded" ? "status-success" : "status-info animate-pulse"} mr-2`} aria-hidden="true" />
      {text}
    </p>
  );
}

function PlanTable({ plan, removeMissing, nameOf }: { plan: Plan; removeMissing: boolean; nameOf: (module: string) => string }) {
  return (
    <div className="scroll-cue max-h-64 overflow-auto rounded-box border border-base-300">
      <table className="table table-sm">
        <thead><tr><th>Module</th><th>Instance</th><th>Change</th><th>Why</th></tr></thead>
        <tbody>
          {plan.items.map((i) => (
            <tr key={i.instance} className="align-top" data-testid="plan-row" data-action={i.action} data-outdated={i.outdated?.join(" ") || undefined}>
              <td className="font-medium">{nameOf(i.module)}</td>
              <td className="font-mono text-xs">{i.instance}</td>
              <td className="whitespace-nowrap"><span className={`status ${kept(i) ? "status-warning" : ACTION[i.action].tone} mr-2`} aria-hidden="true" />{i.action === "remove" && !removeMissing ? "Left running" : label(i)}{kept(i) ? " · outdated" : ""}</td>
              <td className="min-w-56 text-base-content/70">{i.reason}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

const GIB = 1024 ** 3;
const DIMENSION: Record<string, string> = { instances: "Instances", cpu: "CPUs", memory: "Memory", disk: "Disk" };
const amount = (dimension: string, v: number) => (dimension === "memory" || dimension === "disk" ? `${Math.round((v / GIB) * 10) / 10} GiB` : String(v));

/** The deployment against the quotas above its environment, as the server checked it. */
function QuotaReview({ quota }: { quota: QuotaCheck }) {
  return (
    <div className="flex flex-col gap-2 rounded-box border border-base-300 px-3 py-2" data-testid="deploy-quota">
      <p className="font-medium">Quota use after this deployment</p>
      <ul className="flex flex-col gap-1">
        {quota.scopes.flatMap((s) => s.dimensions.map((d) => (
          <li key={`${s.kind}:${s.id}:${d.dimension}`} className="flex flex-wrap items-baseline justify-between gap-x-3" data-testid="deploy-quota-row" data-exceeded={d.exceeded}>
            <span>{DIMENSION[d.dimension] ?? d.dimension} <span className="text-base-content/60">of {s.kind} {s.name}</span></span>
            <span className={`tabular-nums ${d.exceeded ? "text-error" : "text-base-content/70"}`}>{amount(d.dimension, d.used + d.adding)} of {amount(d.dimension, d.limit)}{d.exceeded ? " (over quota)" : ""}</span>
          </li>
        )))}
      </ul>
      {!quota.allowed && <p role="alert" className="text-error" data-testid="deploy-over-quota">Over quota: nothing is deployed. Remove modules, or ask for a larger quota.</p>}
    </div>
  );
}
