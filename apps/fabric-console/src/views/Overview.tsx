// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react";

import type { ApprovalDto, EnvironmentDto, OrganizationDto, ProjectDto, UserDto, WhoAmI } from "@apelora/api-client";

import { client, useLoad } from "../lib/api";
import { actorRef, holds, holdsPlatform, useDirectory } from "../lib/identity";

const OPEN = "link inline-flex min-h-6 items-center";

/** The open requests someone else made that this person may decide: the control plane lists only those. */
const waitingFor = (me: WhoAmI, items: ApprovalDto[]) =>
  items.filter((a) => a.state === "pending" && a.requester !== actorRef(me) && !(Date.parse(a.expiresAt) < Date.now())).length;

/**
 * How many approval requests wait for this person, asked again when they open another page and
 * every minute: a request lapses after 30 minutes, and nothing else tells them about it.
 */
export function useApprovalsWaiting(me: WhoAmI | null, page: string): number {
  const [waiting, setWaiting] = useState(0);
  const decides = me?.kind === "user" && holds(me, "approval.grant");
  useEffect(() => {
    if (!me || !decides) { setWaiting(0); return; }
    let live = true;
    const ask = () => { if (!document.hidden) client.get("approvals").then((r) => { if (live) setWaiting(waitingFor(me, r.items)); }, () => undefined); };
    ask();
    const timer = setInterval(ask, 60_000);
    return () => { live = false; clearInterval(timer); };
  }, [me, decides, page]);
  return waiting;
}

/** Said only when somebody waits. */
export function ApprovalsWaiting({ count }: { count: number }) {
  if (count === 0) return null;
  return (
    <section aria-label="Approvals" className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 rounded-box border border-warning/50 px-4 py-3 text-sm" data-testid="overview-approvals">
      <span className="font-medium">{count === 1 ? "1 request waits for your approval" : `${count} requests wait for your approval`}</span>
      <a href="#/identity/policies?approvals" className={OPEN}>Open approvals</a>
    </section>
  );
}

/** For people whose roles are below the platform: where they may do something, and where to go. */
export function YourAccess({ me, onAuth }: { me: WhoAmI; onAuth: (m: string) => void }) {
  const { names } = useDirectory(me, onAuth, { orgs: true, projects: true, apps: true });
  return (
    <section aria-labelledby="your-access" className="flex flex-col gap-3" data-testid="your-access">
      <h2 id="your-access" className="text-base font-semibold">What you can use</h2>
      {!me.roles?.length ? <p className="text-sm text-base-content/70">{me.role ? <>This token holds the older role <span className="font-medium">{me.role}</span>, across the platform.</> : "You have no role yet. Ask the person who runs Apelora to give you one."}</p> : (
        <ul className="divide-y divide-base-300 rounded-box border border-base-300 text-sm">
          {me.roles.map((r, i) => (
            <li key={i} className="flex flex-col gap-1 px-4 py-3 sm:flex-row sm:justify-between sm:gap-4" data-testid="your-role">
              <span className="font-medium">{r.role}{r.emergency ? " (emergency)" : ""}</span>
              <span className="text-base-content/70">{names.scope(r.scope)}{r.viaGroup ? ", through a group" : ""}</span>
            </li>
          ))}
        </ul>
      )}
      {holds(me, "application.view") && <p className="text-sm text-base-content/70">Applications are designed and deployed in the Studio. <a className="link" href="#/applications">Applications</a> here shows how the deployed ones are doing.</p>}
    </section>
  );
}

type Start = { orgs: OrganizationDto[]; projects: ProjectDto[]; environments: EnvironmentDto[]; users: UserDto[] };

/** The way from an empty installation to the first application, shown to its administrator until it is done. */
export function FirstSteps({ onAuth }: { onAuth: (m: string) => void }) {
  const [state] = useLoad<Start>(async () => {
    const [orgs, projects, users] = await Promise.all([client.get("organizations"), client.get("projects"), client.get("users")]);
    // One environment is enough to know, so only the newest projects are asked for theirs.
    const environments = await Promise.all(projects.items.slice(0, 5).map((p) => client.request("environments", { params: { projectId: p.id } }).then((r) => r.items)));
    return { orgs: orgs.items, projects: projects.items, environments: environments.flat(), users: users.items };
  }, onAuth);
  if (state.kind !== "ok") return null;
  const s = state.data;
  const steps = [
    { done: s.orgs.length > 0, title: "Create an organization", text: "It holds the projects and the people of one company or team.", href: "#/identity/organizations" },
    { done: s.projects.length > 0, title: "Add a project to it", text: "A project holds applications that belong together. Open the organization to add one.", href: "#/identity/organizations" },
    { done: s.environments.length > 0, title: "Add an environment to the project", text: "Applications are deployed into an environment, such as Development or Production.", href: "#/identity/organizations" },
    { done: s.users.length > 1, title: "Add the people who build and run applications", text: "Then give each a role in the project.", href: "#/identity/users" },
  ];
  if (steps.every((x) => x.done)) return null;
  const next = steps.findIndex((x) => !x.done);
  return (
    <section aria-labelledby="first-steps" className="flex flex-col gap-3" data-testid="first-steps">
      <h2 id="first-steps" className="text-base font-semibold">Get ready for the first application</h2>
      <ol className="divide-y divide-base-300 rounded-box border border-base-300 text-sm">
        {steps.map((x, i) => (
          <li key={x.title} className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-4 py-3" data-testid="first-step" data-done={x.done}>
            <span className="min-w-0">
              <span className={x.done ? "text-base-content/70" : "font-medium"}>{i + 1}. {x.title}</span>
              {!x.done && <span className="block text-base-content/70">{x.text}</span>}
            </span>
            {x.done ? <span className="text-base-content/70">Done</span> : i === next ? <a className="btn btn-sm btn-primary" href={x.href}>{x.href.endsWith("users") ? "Open users" : "Open organizations"}</a> : null}
          </li>
        ))}
      </ol>
    </section>
  );
}

/** Whether the first steps are this person's to take. */
export const setsUp = (me: WhoAmI) => holdsPlatform(me, "organization.create") && holdsPlatform(me, "user.view", "user.manage");
