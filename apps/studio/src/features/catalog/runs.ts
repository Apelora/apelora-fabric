// SPDX-License-Identifier: AGPL-3.0-only
import type { ApplicationAssembly, ModuleClass } from "@apelora/assembly-model";
import { TEMPLATES, lookupClass, type Template } from "@apelora/module-catalog";

/** Drawn for the network's sake: they run no instance, and their cables shape the application's network. */
const NETWORK_ONLY = new Set(["gateway", "network"]);

/**
 * What deploying does with a class: `runs` gives it instances in Incus, `network` shapes the
 * application's network, `design` does nothing yet (no tested image, or a component).
 */
export function whatRuns(cls: ModuleClass | undefined): "runs" | "network" | "design" {
  if (cls?.runtime && !cls.composition) return "runs";
  return cls && !cls.custom && NETWORK_ONLY.has(cls.id) ? "network" : "design";
}

/** The modules of a design that nothing runs for, by name. */
export const drawnOnly = (a: ApplicationAssembly): string[] =>
  a.spec.modules.filter((m) => whatRuns(lookupClass(m.classRef.name, m.classRef.version)) === "design").map((m) => m.name);

let sorted: { template: Template; drawn: number; modules: number }[] | undefined;
/** Every template with how many of its modules are only drawn; `drawn: 0` runs as it is. */
export const templatesByWhatRuns = () =>
  (sorted ??= TEMPLATES.map((template) => { const a = template.build(); return { template, drawn: drawnOnly(a).length, modules: a.spec.modules.length }; }));
