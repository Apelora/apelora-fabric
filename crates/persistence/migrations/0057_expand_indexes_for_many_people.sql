-- SPDX-License-Identifier: AGPL-3.0-only
-- What open pages ask for every few seconds, without reading a whole table (measured with
-- scripts/load/people.mjs; docs/design/capacity-many-people.md).

-- The jobs lists: everything, one status, one application.
CREATE INDEX jobs_newest ON jobs (created_at DESC, id);
CREATE INDEX jobs_status_newest ON jobs (status, created_at DESC, id);
CREATE INDEX jobs_application_newest ON jobs (application_id, created_at DESC, id);
-- Whether an application's last network change failed: asked by every open design.
CREATE INDEX jobs_network_sync ON jobs (application_id, updated_at DESC, id) WHERE kind = 'network.sync';
-- An application's latest network change: asked by the supervisor for every application.
CREATE INDEX jobs_network_sync_newest ON jobs (application_id, created_at DESC, id DESC) WHERE kind = 'network.sync';

-- The audit trail of one organization, project or application, newest first.
CREATE INDEX audit_events_organization ON audit_events (((scope->>'organization')::uuid), id) WHERE scope IS NOT NULL;
CREATE INDEX audit_events_project ON audit_events (((scope->>'project')::uuid), id) WHERE scope IS NOT NULL;
CREATE INDEX audit_events_application ON audit_events (((scope->>'application')::uuid), id) WHERE scope IS NOT NULL;

-- Finding a person by the name or address they type.
CREATE INDEX users_username_lower ON users (lower(username));
CREATE INDEX users_email_lower ON users (lower(email));
CREATE INDEX group_members_user ON group_members (user_id);

-- The health of one application's instances.
CREATE INDEX instance_health_application ON instance_health (application_id);
