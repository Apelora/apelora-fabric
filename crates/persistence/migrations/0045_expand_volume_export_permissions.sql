-- SPDX-License-Identifier: AGPL-3.0-only
-- Exporting a volume backup out of the cluster and importing an export back became permissions
-- of their own, `volume.export` and `volume.import` (ADR 0028, amendment 3), so that they can be
-- granted apart from `application.operate` and an approval policy can name them. Until now
-- `application.operate` covered both: a custom role that holds it gains both here, so nobody
-- loses what they could do. Predefined roles are defined in code and already hold them. A role
-- that lists one of them already is not given it twice. Programs built before this migration
-- ignore permission ids they do not know.
UPDATE custom_roles
SET permissions = ARRAY(
    SELECT DISTINCT p
    FROM unnest(permissions || ARRAY['volume.export', 'volume.import']) AS p
    ORDER BY p
)
WHERE 'application.operate' = ANY (permissions)
  AND NOT permissions @> ARRAY['volume.export', 'volume.import'];
