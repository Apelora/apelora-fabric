// SPDX-License-Identifier: AGPL-3.0-only
import type { ReactNode } from "react";
import { DOCS_URL } from "@apelora/assembly-model";

/**
 * Pages of the published documentation the Studio sends people to, instead of naming commands,
 * repository paths or settings on screen (Better Design review item 13).
 */
export const DOCS = {
  /** Running a control plane on your own computer, against a simulated cluster. */
  tryIt: `${DOCS_URL}/start/try-it-on-your-workstation/#part-2-everything-on-a-simulated-cluster`,
  /** Local and shared storage pools, and which one lets a module restart elsewhere. */
  sharedPools: `${DOCS_URL}/concepts/storage/#11-local-pools-and-shared-pools-the-part-that-decides-ha`,
  /** Making the address of a published module reachable from the network outside. */
  publicAddress: `${DOCS_URL}/start/deploy-and-update/#open-it-to-your-network`,
  /** How a module finds the modules it is cabled to. */
  namesInside: `${DOCS_URL}/install/certificates-and-names/#names-inside-an-application`,
  /** Making a module that runs an image of your own. */
  ownImages: `${DOCS_URL}/start/deploy-and-update/#run-an-image-of-your-own`,
  /** Taking a newer build of such an image. */
  newerImage: `${DOCS_URL}/start/deploy-and-update/#take-a-newer-image`,
} as const;

/** A link into the documentation; it opens in a new tab, and says so to screen readers. */
export function DocsLink({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a className="link" href={href} target="_blank" rel="noreferrer">
      {children}<span className="sr-only"> (opens in a new tab)</span>
    </a>
  );
}
