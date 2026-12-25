-- SPDX-License-Identifier: AGPL-3.0-only
-- Secrets of applications (ADR 0033), sealed by the control plane with a key that is not in the
-- database. Only the newest version is kept. Nothing here can be read without the key file.
CREATE TABLE application_secrets (
    id              uuid PRIMARY KEY,
    application_id  uuid NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
    name            text NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9._-]{0,62}$'),
    version         integer NOT NULL DEFAULT 1 CHECK (version > 0),
    key_id          text NOT NULL CHECK (key_id ~ '^[0-9a-f]{16}$'),
    wrapped_key     bytea NOT NULL,
    sealed          bytea NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    updated_by      text NOT NULL,
    updated_by_name text NOT NULL,
    UNIQUE (application_id, name)
);
