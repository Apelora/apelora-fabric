// SPDX-License-Identifier: AGPL-3.0-only
import { DOCS_URL } from "@apelora/assembly-model";

/**
 * Pages of the published documentation the Console sends people to, instead of naming commands,
 * repository paths or settings on screen. The page names are the website's (its content/docs.json).
 */
export const DOCS = {
  /** The control plane or the worker is down. */
  apiOutage: `${DOCS_URL}/runbooks/api-outage/`,
  /** Giving the control plane the cluster's address and its Incus identity. */
  connectIncus: `${DOCS_URL}/install/install-on-your-servers/#4-put-the-incus-credentials-on-the-host`,
  /** Every setting the services read, with its default. */
  settings: `${DOCS_URL}/install/settings/`,
  incusTroubleshooting: `${DOCS_URL}/install/incus-troubleshooting/`,
  certificates: `${DOCS_URL}/runbooks/certificates/`,
  incusUpgrade: `${DOCS_URL}/runbooks/incus-rolling-upgrade/`,
  monitoring: `${DOCS_URL}/concepts/monitoring/`,
  databaseBackup: `${DOCS_URL}/runbooks/apelora-database-backup/`,
  sectors: `${DOCS_URL}/install/sectors/`,
  maas: `${DOCS_URL}/design/provisioner-maas/`,
  tenancy: `${DOCS_URL}/runbooks/tenancy-quotas/`,
  signIn: `${DOCS_URL}/install/sign-in/`,
  memberMaintenance: `${DOCS_URL}/runbooks/member-maintenance/`,
  storage: `${DOCS_URL}/concepts/storage/`,
  volumes: `${DOCS_URL}/runbooks/volumes/`,
  upgrades: `${DOCS_URL}/runbooks/backups-and-upgrades/`,
} as const;
