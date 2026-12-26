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
  /** Trusting a collector's certificate on Incus for metrics only. */
  monitoringIncus: `${DOCS_URL}/concepts/monitoring/#41-incus-servers-and-instances`,
  /** JSON logs, traces and the example collector stack. */
  monitoringLogs: `${DOCS_URL}/concepts/monitoring/#24-logs-traces-and-profiles`,
  databaseBackup: `${DOCS_URL}/runbooks/apelora-database-backup/`,
  sectors: `${DOCS_URL}/install/sectors/`,
  maas: `${DOCS_URL}/design/provisioner-maas/`,
  tenancy: `${DOCS_URL}/runbooks/tenancy-quotas/`,
  signIn: `${DOCS_URL}/install/sign-in/`,
  memberMaintenance: `${DOCS_URL}/runbooks/member-maintenance/`,
  storage: `${DOCS_URL}/concepts/storage/`,
  volumes: `${DOCS_URL}/runbooks/volumes/`,
  /** What an account at a registry is for, and where its password is kept. */
  registryAccounts: `${DOCS_URL}/start/deploy-and-update/#use-an-image-that-needs-a-sign-in`,
  upgrades: `${DOCS_URL}/runbooks/backups-and-upgrades/`,
} as const;

/**
 * One setting's entry in the settings reference (`DATABASE_URL`, `APELORA_REBALANCE`): where
 * whoever runs Apelora reads how to set it, so the screen can say what to do in words.
 */
export const settingDoc = (name: string): string => `${DOCS.settings}#${name.toLowerCase()}`;
