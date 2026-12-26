-- SPDX-License-Identifier: AGPL-3.0-only
-- Accounts at container registries (ADR 0035). One belongs to an organisation and serves its
-- applications only. `sealed` holds the registry's address, the user name and the password, under
-- the same key file as the secrets of applications; the columns beside it are for the list.
CREATE TABLE registry_accounts (
    id              uuid PRIMARY KEY,
    organization_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    server          text NOT NULL CHECK (server ~ '^https://[^/@[:space:]]+$'),
    username        text NOT NULL CHECK (length(username) BETWEEN 1 AND 255),
    version         integer NOT NULL DEFAULT 1 CHECK (version > 0),
    key_id          text NOT NULL CHECK (key_id ~ '^[0-9a-f]{16}$'),
    wrapped_key     bytea NOT NULL,
    sealed          bytea NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    updated_by      text NOT NULL,
    updated_by_name text NOT NULL,
    UNIQUE (organization_id, server)
);
