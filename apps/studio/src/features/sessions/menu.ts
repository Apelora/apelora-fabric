import { KIND_ACTION, instancesOf, kindOf, unavailableReason, useSessions } from "./sessions";

/** Menu entries (as the canvas menu models them) for sessions into one module's instances. */
export interface SessionMenuItem {
  type: "item";
  id: string;
  label: string;
  hint?: string;
  disabled?: boolean;
  run?: () => void;
  children?: SessionMenuItem[];
}

/**
 * Right-click entries for a module of the application on screen. Empty unless the control
 * plane knows deployed instances of it, so the design canvas of an undeployed draft never offers
 * a session. Each entry says why it is unavailable instead of silently disappearing.
 */
export function sessionMenuItems(moduleId: string): SessionMenuItem[] {
  const { access, app, open } = useSessions.getState();
  const instances = instancesOf(access, moduleId);
  if (!app || !access?.observed || instances.length === 0) return [];
  const kinds = [...new Set(instances.flatMap((i) => i.kinds.map((k) => k.kind)))];
  return kinds.map((kind): SessionMenuItem => {
    const offers = instances.flatMap((i) => {
      const k = kindOf(i, kind);
      return k ? [{ i, k }] : [];
    });
    const action = kind === "rdp" ? KIND_ACTION.rdp : `${KIND_ACTION[kind]}…`;
    const entries = offers.map(({ i, k }): SessionMenuItem => {
      const reason = unavailableReason(i, k);
      const hint = [offers.length === 1 && i.instance, reason || (k.approvalRequired && "needs approval")].filter(Boolean).join(" · ");
      return {
        type: "item",
        id: `session-${kind}-${i.instance}`,
        label: offers.length > 1 ? i.instance : action,
        ...(hint && { hint }),
        ...(reason ? { disabled: true } : {
          disabled: false,
          run: () => open({ app, instance: i.instance, module: moduleId, kind, approvalRequired: k.approvalRequired }),
        }),
      };
    });
    if (entries.length === 1) return entries[0]!;
    return { type: "item", id: `session-${kind}`, label: action, children: entries };
  });
}
