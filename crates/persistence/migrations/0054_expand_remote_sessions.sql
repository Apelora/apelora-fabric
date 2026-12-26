-- SPDX-License-Identifier: AGPL-3.0-only
-- Tickets for terminal and remote desktop sessions, and the sessions that are open (ADR 0036).
-- The control plane process that issues a ticket need not be the one that serves the session, and
-- every process lists and ends the sessions of all. A row goes when its session ends, or ten
-- minutes after its ticket expired or its process went without a word. What stays is the audit
-- trail; nothing that was typed or shown is ever here.
CREATE TABLE remote_sessions (
    id              uuid PRIMARY KEY,
    -- SHA-256 of the ticket until it is spent, which happens once.
    ticket_hash     bytea UNIQUE CHECK (octet_length(ticket_hash) = 32),
    ticket_expires  timestamptz NOT NULL,
    -- Whose session, and what the sign-in it was asked for with said.
    user_id         uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    person          text NOT NULL,
    groups          uuid[] NOT NULL,
    mfa             boolean NOT NULL,
    sign_in         uuid,
    sign_in_method  text,
    -- Where the application was when the session was asked for.
    organization_id uuid,
    project_id      uuid,
    application_id  uuid,
    environment     text,
    pool            text,
    application     text NOT NULL,
    incus_project   text NOT NULL,
    instance        text NOT NULL,
    module          text NOT NULL,
    kind            text NOT NULL,
    program         text,
    cols            integer NOT NULL,
    rows            integer NOT NULL,
    origin          text,
    approval        uuid,
    -- Set when the ticket is spent. The process says every ten seconds that it still serves it.
    process         uuid,
    started_at      timestamptz,
    ends_by         timestamptz,
    idle_secs       bigint,
    last_input_at   timestamptz,
    seen_at         timestamptz,
    stop_asked_at   timestamptz,
    CHECK ((process IS NULL) = (ticket_hash IS NOT NULL))
);
CREATE INDEX remote_sessions_user ON remote_sessions (user_id);
CREATE INDEX remote_sessions_process ON remote_sessions (process) WHERE process IS NOT NULL;

-- When each person asked for a session, for the limit per minute.
CREATE TABLE remote_session_requests (
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX remote_session_requests_user ON remote_session_requests (user_id, at);
