import type { CertificateStatus } from "@apelora/api-client";

import { DocsLink, Notice, SectionHeader } from "../components/ui";
import { DOCS } from "../lib/docs";


/** Titles for the three ids an older control plane reports without a title of its own. */
const LEGACY: Record<string, { title: string; usedFor: string }> = {
  deploy: { title: "Incus deploy identity", usedFor: "Client certificate the control plane and the worker use (restricted to the deploy projects)" },
  admin: { title: "Incus admin identity", usedFor: "Unrestricted client certificate, control plane only (join tokens, evacuation, cluster settings)" },
  server: { title: "Incus server", usedFor: "The cluster certificate Apelora trusts" },
};

const titleOf = (c: CertificateStatus) => c.title || LEGACY[c.certificate]?.title || c.certificate;
const usedForOf = (c: CertificateStatus) => c.usedFor || LEGACY[c.certificate]?.usedFor || "";

/** When a certificate expires, in words. The notice above the list names the runbook. */
export function expiry(c: CertificateStatus): string {
  if (c.state === "unreadable" || !c.expiresAt) return "Could not be read";
  const date = new Date(c.expiresAt).toLocaleDateString();
  if (c.state === "expired") return `Expired ${date} · renew it`;
  const left = `${c.daysLeft} ${c.daysLeft === 1 ? "day" : "days"} left`;
  return c.state === "expiring" ? `${left} · renew it soon` : `${left} · until ${date}`;
}

const DOT: Record<string, string> = { ok: "status-success", expiring: "status-warning", expired: "status-error", unreadable: "status-error" };
/** A renewed web certificate the control plane would not load (the note says why). */
const refused = (c: CertificateStatus) => c.certificate === "web" && !!c.note?.startsWith("A new file was refused");
const NEEDS_ACTION = (c: CertificateStatus) => c.state !== "ok" || refused(c);

/** Unreadable first, then the soonest to expire: the list reads as a to-do. */
export const byUrgency = (list: CertificateStatus[]) =>
  [...list].sort((a, b) => Number(b.state === "unreadable") - Number(a.state === "unreadable") || a.daysLeft - b.daysLeft);

/**
 * Administration → System → Certificates: every certificate Apelora uses or trusts, with who it
 * names, who issued it, where it is used and when it expires. Read-only: certificates are
 * renewed on the servers that hold them.
 */
export function CertificatesList({ certificates }: { certificates: CertificateStatus[] }) {
  const due = certificates.filter(NEEDS_ACTION);
  return (
    <section className="flex flex-col gap-2" aria-label="Certificates" data-testid="certificates">
      <SectionHeader title="Certificates" count={certificates.length} />
      {due.length > 0 && (
        <Notice tone="warn" testId="certificates-due" title={due.length === 1 ? "1 certificate needs attention" : `${due.length} certificates need attention`}>
          They are listed first. <DocsLink href={DOCS.certificates}>How to renew a certificate</DocsLink>
        </Notice>
      )}
      {certificates.length === 0
        ? <p className="text-sm text-base-content/70">No certificates: the control plane uses mock data and serves plain HTTP.</p>
        : (
          <ul className="divide-y divide-base-300 rounded-box border border-base-300 text-sm">
            {byUrgency(certificates).map((c) => {
              const selfSigned = !!c.subject && c.subject === c.issuer;
              return (
                <li key={c.certificate} className="flex flex-col gap-2 px-4 py-3 md:flex-row md:justify-between md:gap-6" data-testid="certificate-row" data-state={c.state}>
                  <div className="flex min-w-0 flex-col gap-1">
                    <span className="font-medium">{titleOf(c)}</span>
                    {usedForOf(c) && <span className="text-base-content/70">{usedForOf(c)}</span>}
                    {c.subject && (
                      <dl className="mt-1 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs text-base-content/70">
                        <dt>Subject</dt><dd className="min-w-0 break-words" data-testid="certificate-subject">{c.subject}</dd>
                        <dt>Issuer</dt><dd className="min-w-0 break-words" data-testid="certificate-issuer">{selfSigned ? "Self-signed" : c.issuer}</dd>
                        {(c.names?.length ?? 0) > 0 && <><dt>Names</dt><dd className="min-w-0 break-words">{c.names.join(", ")}</dd></>}
                        {c.setting && <><dt>Set by</dt><dd className="min-w-0 break-words"><code>{c.setting}</code></dd></>}
                      </dl>
                    )}
                    {c.note && (
                      <p className="mt-1 flex items-start gap-2 text-xs" data-testid="certificate-note">
                        {refused(c) && <span className="status status-warning mt-1 shrink-0" aria-hidden="true" />}
                        <span className={refused(c) ? "font-medium" : "text-base-content/70"}>{c.note}</span>
                      </p>
                    )}
                  </div>
                  <span className="flex shrink-0 items-start gap-2 md:justify-end md:whitespace-nowrap md:text-right">
                    <span className={`status mt-2 shrink-0 ${DOT[c.state] ?? "status-neutral"}`} aria-hidden="true" />
                    <span data-testid="certificate-expiry">{expiry(c)}</span>
                  </span>
                </li>
              );
            })}
          </ul>
        )}
    </section>
  );
}
