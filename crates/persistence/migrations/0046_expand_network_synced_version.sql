-- SPDX-License-Identifier: AGPL-3.0-only
-- The Apelora version whose worker last completed a network sync of the deployment. A release
-- can change the rules a sync writes, so after an upgrade the supervisor syncs every deployment
-- that another version synced last. NULL: no sync completed since this column exists.
ALTER TABLE application_deployments ADD COLUMN network_synced_version text;
