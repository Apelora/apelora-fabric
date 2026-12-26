// SPDX-License-Identifier: AGPL-3.0-only
import { useRef, useState } from "react";
import { MAX_VOLUMES, SECRETS_DIR, numericUser, slug } from "@apelora/assembly-model";

import { newPortKey, type Draft, type DraftPort } from "../../features/catalog/customCatalog";
import { emptyImage, freeName, lookUpImage, missingVolumes, newRowKey, shortDigest, type DraftImage, type DraftVariable, type DraftVolume } from "../../features/catalog/imageDraft";
import { DOCS, DocsLink } from "../chrome/DocsLink";
import { IconPlus, IconTrash } from "../icons";

const PROCESSORS = { x86_64: "x86-64", aarch64: "ARM64" } as const;
/** `a`, `a and b`, `a, b and c`. */
const list = (words: readonly string[]) => (words.length < 2 ? words.join("") : `${words.slice(0, -1).join(", ")} and ${words.at(-1)}`);

function Group({ title, onAdd, addLabel, addTestId, full, children }: { title: string; onAdd?: () => void; addLabel?: string; addTestId?: string; full?: boolean; children: React.ReactNode }) {
  return (
    <section aria-label={title}>
      <div className="mb-1 flex min-h-6 items-center justify-between">
        <h4 className="text-xs font-semibold text-base-content/70">{title}</h4>
        {onAdd && !full && <button type="button" className="btn btn-ghost btn-xs" data-testid={addTestId} aria-label={addLabel} onClick={onAdd}><IconPlus size={12} />Add</button>}
      </div>
      {children}
    </section>
  );
}

/** The image's ports the module has no terminal for yet. */
function missingPorts(d: Draft) {
  const have = new Set(d.ports.filter((p) => p.direction === "input").map((p) => p.number.trim()));
  return (d.image.pinned?.facts?.ports ?? []).filter((p) => !have.has(String(p.number)));
}

/** Ports from an image: the first one fills an input nobody has changed, the others are added. */
function withPorts(d: Draft): DraftPort[] {
  const ports = [...d.ports];
  for (const p of missingPorts(d)) {
    const free = ports.findIndex((x) => x.direction === "input" && x.name === "in" && x.type === "tcp" && x.number === "");
    const names = new Set(ports.filter((x) => x.direction === "input").map((x) => x.name.trim().toLowerCase()));
    const name = names.has(p.type) || p.type === "tcp" ? `${p.type}-${p.number}` : p.type;
    if (free >= 0) ports[free] = { ...ports[free]!, name, type: p.type, number: String(p.number), optional: true };
    else ports.push({ key: newPortKey(), name, direction: "input", type: p.type, optional: true, multiplicity: "many", description: "", number: String(p.number) });
  }
  return ports;
}

/** What the module runs (ADR 0034): an image, pinned by a lookup, and what its program is given. */
export function ImageTab({ d, patch }: { d: Draft; patch: (p: Partial<Draft>) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // An answer that arrives after the name changed, or after another lookup, is not used.
  const asked = useRef("");
  const latest = useRef(d);
  latest.current = d;
  const im = d.image;
  const set = (p: Partial<DraftImage>) => patch({ image: { ...latest.current.image, ...p } });

  if (d.kept) {
    return (
      <div data-testid="designer-image" className="flex flex-col items-start gap-2">
        <p className="text-xs">It runs the same as the catalog module it was made from.</p>
        <button type="button" className="btn btn-sm" data-testid="image-own" onClick={() => patch({ kept: null, image: emptyImage() })}>Use an image of my own</button>
      </div>
    );
  }

  const lookUp = async () => {
    const text = im.image.trim();
    asked.current = text;
    setBusy(true); setError(null);
    const r = await lookUpImage(text);
    if (asked.current !== text || latest.current.image.image.trim() !== text) return;
    setBusy(false);
    if (!r.ok) { setError(r.error); return; }
    const now = latest.current.image;
    const user = r.pinned.facts?.user;
    set({ pinned: r.pinned, ...(now.user === "" && user && numericUser(user) ? { user: user.trim() } : {}) });
  };

  const facts = im.pinned?.facts;
  const [ports, folders] = [missingPorts(d), missingVolumes(im)];
  const canAdd = ports.length + folders.length > 0;
  const addFolders = (): DraftVolume[] => folders.slice(0, MAX_VOLUMES - im.volumes.length).reduce<DraftVolume[]>((all, path) => [...all, { key: newRowKey(), name: freeName(all.map((v) => v.name)), path, sizeGiB: "10" }], im.volumes);
  const says = [
    ...(facts?.ports.length ? [`listens on ${list(facts.ports.map((p) => String(p.number)))}`] : []),
    ...(facts?.volumes.length ? [`keeps data in ${list(facts.volumes)}`] : []),
  ];
  const variable = (key: string, p: Partial<DraftVariable>) => set({ environment: im.environment.map((v) => (v.key === key ? { ...v, ...p } : v)) });
  const volume = (key: string, p: Partial<DraftVolume>) => set({ volumes: im.volumes.map((v) => (v.key === key ? { ...v, ...p } : v)) });
  const fields = d.properties.filter((p) => p.label.trim()).map((p) => ({ ...p, id: p.id ?? slug(p.label.trim()) }));
  const secrets = fields.filter((p) => p.type === "secret");
  const insert = fields.filter((p) => p.type !== "secret").map((p) => `{${p.id}}`);
  const namedUser = facts?.user && !numericUser(facts.user) && facts.user !== "root" ? facts.user : null;

  return (
    <div data-testid="designer-image" className="flex flex-col gap-4">
      <form onSubmit={(e) => { e.preventDefault(); void lookUp(); }}>
        <label htmlFor="image-name" className="text-xs font-semibold text-base-content/70">Container image</label>
        <div className="mt-1 flex gap-2">
          <input id="image-name" className="input input-sm min-w-0 flex-1 font-mono" data-testid="image-name" autoComplete="off" spellCheck={false} maxLength={300} value={im.image}
            aria-describedby={error ? "image-error image-hint" : "image-hint"} aria-invalid={error ? true : undefined}
            onChange={(e) => { asked.current = ""; setBusy(false); setError(null); set({ image: e.target.value, pinned: null }); }} />
          <button type="submit" className="btn btn-sm" data-testid="image-lookup" disabled={busy}>{busy && <span className="loading loading-spinner loading-xs" aria-hidden="true" />}Look up</button>
        </div>
        {error && <p id="image-error" role="alert" className="mt-1 text-xs text-error" data-testid="image-error">{error}</p>}
        {!im.pinned && <p id="image-hint" className="mt-1 text-xs text-base-content/70">Its name with a tag, such as ghcr.io/acme/shop:1.4. Without an image, the module is only drawn. <DocsLink href={DOCS.ownImages}>About your own images</DocsLink></p>}
        <div role="status">
          {im.pinned && (
            <div id="image-hint" className="mt-2 rounded-box border border-base-300 bg-base-200 p-3 text-xs" data-testid="image-pinned">
              <p>Every server runs this build: <span className="font-mono" title={im.pinned.image.reference}>{shortDigest(im.pinned.image.reference)}</span>, for {list(im.pinned.architectures.map((a) => PROCESSORS[a]))}.</p>
              {says.length > 0 && <p className="mt-1" data-testid="image-says">The image {list(says)}.</p>}
              {canAdd && <button type="button" className="btn btn-xs mt-2" data-testid="image-use-facts" onClick={() => patch({ ports: withPorts(d), image: { ...im, volumes: addFolders() } })}>{ports.length && folders.length ? "Add its ports and storage" : ports.length ? "Add its ports" : "Add its storage"}</button>}
            </div>
          )}
        </div>
      </form>

      {im.pinned && (
        <>
          <label className="block">
            <span className="mb-1 block text-xs font-semibold text-base-content/70">Command</span>
            <input className="input input-sm w-full font-mono" data-testid="image-command" autoComplete="off" spellCheck={false} value={im.command} onChange={(e) => set({ command: e.target.value })} />
            <span className="mt-1 block break-words text-xs text-base-content/70">{facts?.command.length ? <>Leave it empty to run the image's own: <span className="font-mono">{facts.command.join(" ")}</span></> : "Leave it empty to run the image's own."}</span>
          </label>

          <Group title="Variables" addLabel="Add a variable" addTestId="image-add-variable" onAdd={() => set({ environment: [...im.environment, { key: newRowKey(), name: "", value: "" }] })}>
            <ul className="flex flex-col gap-2">
              {im.environment.map((v) => (
                <li key={v.key} className="flex gap-1" data-testid="image-variable">
                  <input className="input input-xs min-w-0 flex-1 font-mono" aria-label="Variable name" autoComplete="off" spellCheck={false} maxLength={128} value={v.name} onChange={(e) => variable(v.key, { name: e.target.value })} />
                  <input className="input input-xs min-w-0 flex-[1.4] font-mono" aria-label={`Value of ${v.name || "the variable"}`} autoComplete="off" spellCheck={false} maxLength={1024} value={v.value} onChange={(e) => variable(v.key, { value: e.target.value })} />
                  <button type="button" className="btn btn-ghost btn-xs btn-square" aria-label={`Delete ${v.name || "the variable"}`} onClick={() => set({ environment: im.environment.filter((x) => x.key !== v.key) })}><IconTrash size={12} /></button>
                </li>
              ))}
            </ul>
            <p className="text-xs text-base-content/70 [ul:not(:empty)+&]:mt-1">Everybody who sees the design sees these values.{insert.length > 0 && <> To use a configuration field, write <span className="font-mono">{insert.slice(0, 4).join(", ")}</span>.</>}</p>
          </Group>

          <Group title="Secrets">
            {secrets.length === 0 ? <p className="text-xs text-base-content/70">To give the program a password, add a field of type <span className="font-mono">secret</span> under Configuration. It arrives as a file.</p> : (
              <ul className="flex flex-col gap-2">
                {secrets.map((p) => {
                  const s = im.secrets[p.key] ?? { file: "", variable: "" };
                  return (
                    <li key={p.key} data-testid="image-secret">
                      <label className="block text-xs">
                        <span className="block break-all">{p.label} arrives in <span className="font-mono">{SECRETS_DIR}/{s.file || p.id}</span></span>
                        <span className="mt-1 flex items-center gap-2"><span className="shrink-0 text-base-content/70">Variable with this path</span>
                          <input className="input input-xs min-w-0 flex-1 font-mono" autoComplete="off" spellCheck={false} maxLength={128} value={s.variable} onChange={(e) => set({ secrets: { ...im.secrets, [p.key]: { ...s, variable: e.target.value } } })} /></span>
                      </label>
                    </li>
                  );
                })}
              </ul>
            )}
          </Group>

          <Group title="Storage" addLabel="Add storage" addTestId="image-add-volume" full={im.volumes.length >= MAX_VOLUMES} onAdd={() => set({ volumes: [...im.volumes, { key: newRowKey(), name: freeName(im.volumes.map((v) => v.name)), path: "/data", sizeGiB: "10" }] })}>
            {im.volumes.length === 0 ? <p className="text-xs text-base-content/70">None. What the program writes is lost when its container is replaced.</p> : (
              <ul className="flex flex-col gap-2">
                {im.volumes.map((v) => (
                  <li key={v.key} className="flex items-center gap-1" data-testid="image-volume">
                    <input className="input input-xs min-w-0 flex-[2] font-mono" aria-label={`Folder of ${v.name}`} autoComplete="off" spellCheck={false} maxLength={255} value={v.path} onChange={(e) => volume(v.key, { path: e.target.value })} />
                    <input className="input input-xs w-16 tabular-nums" inputMode="decimal" aria-label={`Size of ${v.name} in GiB`} value={v.sizeGiB} onChange={(e) => volume(v.key, { sizeGiB: e.target.value })} />
                    <span className="text-xs text-base-content/70">GiB</span>
                    <button type="button" className="btn btn-ghost btn-xs btn-square" aria-label={`Delete ${v.name}`} onClick={() => set({ volumes: im.volumes.filter((x) => x.key !== v.key) })}><IconTrash size={12} /></button>
                  </li>
                ))}
              </ul>
            )}
          </Group>

          {im.volumes.length + secrets.length > 0 && (
            <label className="block">
              <span className="mb-1 block text-xs font-semibold text-base-content/70">User number</span>
              <input className="input input-sm w-32 font-mono" data-testid="image-user" autoComplete="off" value={im.user} onChange={(e) => set({ user: e.target.value })} />
              <span className="mt-1 block text-xs text-base-content/70">{namedUser ? `The image runs as “${namedUser}”. Enter that user's number, or it cannot open its storage and secrets.` : "Who owns the storage and secrets in the image. Empty means root."}</span>
            </label>
          )}

          {im.volumes.length === 0 && (
            <label className="flex min-h-6 items-start gap-2 text-xs">
              <input type="checkbox" className="checkbox checkbox-xs mt-0.5" data-testid="image-several" checked={im.several} onChange={(e) => set({ several: e.target.checked })} />
              <span>It can run as several copies<span className="block text-base-content/70">A copy that is lost is started again on another server.</span></span>
            </label>
          )}
        </>
      )}
    </div>
  );
}
