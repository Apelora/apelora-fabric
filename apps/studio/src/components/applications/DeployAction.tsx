import { useState } from "react";

import { useBackend } from "../../features/applications/backend";
import { useLifecycle } from "../../features/applications/lifecycle";
import type { AppDetailView, AppView } from "../../features/applications/model";
import { useAppToasts } from "../../features/applications/toast";
import { IconSpinner, IconUpload } from "../icons";
import { DeployVersionDialog } from "./DeployVersionDialog";

/** Why its design cannot be changed or published by this person, or null when it can. */
export function designReason(app: AppView): string | null {
  const may = app.actions.design as AppView["actions"]["design"] | undefined;
  return may && !may.allowed ? sentence(may.reason) ?? "You cannot change this application's design." : null;
}

/** Why its secrets cannot be changed, or it cannot be archived, by this person. A control plane older than this Studio does not say. */
export function mayNot(app: AppView, action: "secrets" | "archive"): string | null {
  const may = app.actions[action] as AppView["actions"]["secrets"] | undefined;
  return may && !may.allowed ? sentence(may.reason) ?? "Your roles do not let you do this." : null;
}

const sentence = (s: string | null | undefined): string | null => (s ? `${s.charAt(0).toUpperCase()}${s.slice(1)}${/[.!?]$/.test(s) ? "" : "."}` : null);

/** Why this application cannot be deployed right now, or null when it can. */
export function deployReason(app: AppView, kind: "api" | "local"): string | null {
  if (kind !== "api") return "Deploying needs a control plane. Connect to one from the header.";
  // A control plane older than this Studio does not say.
  const may = app.actions.deploy as AppView["actions"]["deploy"] | undefined;
  if (app.archived) return "This application is archived. Restore it in Settings first.";
  if (may && !may.allowed) return sentence(may.reason) ?? "You cannot deploy this application.";
  if (app.latestRevision == null) return "Nothing is published yet. Open the designer and publish a version first.";
  return null;
}

/** Deploy…: what a control needs to offer it. `open` loads the versions; `dialog` is the version dialog, to render while it is set. */
export function useDeployCommand(app: AppView) {
  const backend = useBackend((s) => s.backend);
  const toast = useAppToasts((s) => s.push);
  const [detail, setDetail] = useState<AppDetailView | null>(null);
  const [busy, setBusy] = useState(false);
  const reason = deployReason(app, backend.kind);
  const open = () => {
    if (busy || reason) return;
    setBusy(true);
    backend.get(app.name).then(setDetail, (e: unknown) => toast("error", e instanceof Error ? e.message : String(e))).finally(() => setBusy(false));
  };
  const dialog = detail ? <DeployVersionDialog app={detail.application} versions={detail.versions} onClose={() => setDetail(null)} onDone={() => useLifecycle.setState((s) => ({ bump: s.bump + 1 }))} /> : null;
  return { reason, busy, open, dialog };
}

/** Deploy…: asks which published version, shows what would change, and only then deploys. */
export function DeployAction({ app, size = "xs" }: { app: AppView; size?: "xs" | "sm" }) {
  const { reason, busy, open, dialog } = useDeployCommand(app);
  return (
    <>
      <span title={reason ?? `Deploy a published version of ${app.name}`}>
        <button type="button" className={`btn btn-${size} btn-outline`} disabled={!!reason || busy} aria-label={`Deploy ${app.name}`} data-testid="action-deploy" data-allowed={!reason} onClick={open}>
          {busy ? <span className="animate-spin"><IconSpinner size={13} /></span> : <IconUpload size={13} />}
          <span>Deploy…</span>
        </button>
      </span>
      {dialog}
    </>
  );
}
