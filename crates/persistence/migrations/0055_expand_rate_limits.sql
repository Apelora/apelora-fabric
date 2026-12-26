-- SPDX-License-Identifier: AGPL-3.0-only
-- The limits that every control plane process counts together (ADR 0037): sign-in attempts and
-- refused credentials per client address, and image look-ups per caller. A row says when that
-- caller's allowance is full again; from then on it says nothing, and is deleted.
-- Unlogged: a count costs no write to disk, and losing the counts in a crash loses minutes of them.
CREATE UNLOGGED TABLE rate_limits (
    kind     text NOT NULL,
    key      text NOT NULL,
    full_at  timestamptz NOT NULL,
    -- Refused since it was last allowed something: only the first refusal is a warning in the log.
    refusing boolean NOT NULL DEFAULT false,
    PRIMARY KEY (kind, key)
);
