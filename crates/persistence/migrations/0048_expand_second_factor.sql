-- SPDX-License-Identifier: AGPL-3.0-only
-- A second factor for local accounts (ADR 0032): one-time codes from an app, and recovery codes.

CREATE TABLE second_factors (
    user_id      uuid PRIMARY KEY REFERENCES local_credentials(user_id) ON DELETE CASCADE,
    -- The app's secret, encrypted with a key derived from the person's password.
    sealed       bytea NOT NULL,
    -- NULL until the person has shown a code from the app; until then sign-in does not ask.
    confirmed_at timestamptz,
    -- The 30-second step of the last accepted code: a code works once.
    last_step    bigint NOT NULL DEFAULT 0,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE recovery_codes (
    user_id   uuid NOT NULL REFERENCES second_factors(user_id) ON DELETE CASCADE,
    -- SHA-256 of a random code of 80 bits; deleted when the code is used.
    code_hash bytea NOT NULL,
    PRIMARY KEY (user_id, code_hash)
);

-- Whether the person showed a second factor at this sign-in.
ALTER TABLE user_sessions ADD COLUMN mfa boolean NOT NULL DEFAULT false;
