-- SPDX-License-Identifier: AGPL-3.0-only
-- Whether the tag of an image that runs has a newer build at its registry (ADR 0034). One row per
-- deployed build, with the tag it was looked up by. A control plane that asks takes the row first by
-- moving `next_at`, so that several never ask for the same one.
CREATE TABLE image_checks (
    application_id uuid NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
    server         text NOT NULL,
    deployed       text NOT NULL CHECK (deployed LIKE '%@sha256:%'),
    tag            text NOT NULL,
    -- The digest the tag had when the registry last answered, and since when it is another one.
    newest         text,
    newer_since    timestamptz,
    checked_at     timestamptz,
    -- Why the last check had no answer, in words a person may read.
    problem        text,
    next_at        timestamptz NOT NULL,
    PRIMARY KEY (application_id, server, deployed)
);
