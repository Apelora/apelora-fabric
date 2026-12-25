// SPDX-License-Identifier: AGPL-3.0-only
import type { ModuleClass } from "@apelora/assembly-model";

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
