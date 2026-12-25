-- SPDX-License-Identifier: AGPL-3.0-only
-- Whether a provider really brings a second factor (ADR 0032, point 11): when a person first
-- signed in through it with one, and whether they were a Platform Super Admin through one of the
-- provider's own groups when they last did. Apelora knows those groups only from the token.

ALTER TABLE users
    ADD COLUMN mfa_seen_at timestamptz,
    ADD COLUMN mfa_provider_admin boolean NOT NULL DEFAULT false;

UPDATE users u SET mfa_seen_at = s.at
FROM (SELECT actor, min(at) AS at FROM audit_events
      WHERE action = 'auth.oidc.signed_in' AND detail->'mfa' = 'true'::jsonb
      GROUP BY actor) s
WHERE s.actor = 'user:' || u.id::text;

-- Who is in a provider's group was never recorded. Until a person's next sign-in says better,
-- assume it where such a group holds the role: no local account has a second factor yet.
UPDATE users u SET mfa_provider_admin = true
WHERE u.mfa_seen_at IS NOT NULL AND EXISTS (
    SELECT 1 FROM groups g
    JOIN role_assignments ra ON ra.principal_type = 'group' AND ra.principal_id = g.id
    WHERE g.external_source = rtrim(u.issuer, '/') AND ra.builtin_role = 'platform-super-admin'
      AND ra.scope_type = 'platform' AND ra.kind = 'standard' AND ra.revoked_at IS NULL);
