// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react";

/** Whether a media query matches, kept current as the window changes. */
export const useMedia = (query: string) => useSyncExternalStore(
  (change) => { const q = window.matchMedia(query); q.addEventListener("change", change); return () => q.removeEventListener("change", change); },
  () => window.matchMedia(query).matches,
);
