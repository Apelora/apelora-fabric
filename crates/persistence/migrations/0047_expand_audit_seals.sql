-- SPDX-License-Identifier: AGPL-3.0-only
-- A chain of digests over the audit trail (ADR 0031). Each seal covers the entries after the seal
-- before it, and its digest includes that seal's digest, so an entry that is changed, removed or
-- slipped in later no longer matches. The services can add seals and never change one.
CREATE TABLE audit_seals (
    id          bigint PRIMARY KEY CHECK (id > 0),
    last_event  bigint NOT NULL,
    events      bigint NOT NULL CHECK (events > 0),
    digest      text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    sealed_at   timestamptz NOT NULL DEFAULT now()
);

CREATE FUNCTION audit_seals_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_seals is append-only';
END
$$;
CREATE TRIGGER audit_seals_no_change BEFORE UPDATE OR DELETE ON audit_seals
    FOR EACH ROW EXECUTE FUNCTION audit_seals_append_only();
CREATE TRIGGER audit_seals_no_truncate BEFORE TRUNCATE ON audit_seals
    FOR EACH STATEMENT EXECUTE FUNCTION audit_seals_append_only();

-- The last check of the whole chain, for the alert. One row.
CREATE TABLE audit_seal_check (
    one         boolean PRIMARY KEY DEFAULT true CHECK (one),
    checked_at  timestamptz NOT NULL,
    seals       bigint NOT NULL,
    events      bigint NOT NULL,
    problem     text
);
