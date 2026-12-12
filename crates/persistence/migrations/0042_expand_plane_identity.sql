-- SPDX-License-Identifier: AGPL-3.0-only
-- This plane's identity (enterprise review A9, ADR 0027): one row, made when this migration
-- runs. A database restored from a backup keeps the row, so the restored plane has the same id
-- and epoch as the original until `apelora-control-plane plane advance` raises the epoch. The
-- worker compares the row with the record it keeps in Incus (the `apelora-plane` profile) and
-- changes nothing while another plane, or a newer copy of this one, is recorded there.
CREATE TABLE plane (
    -- Always true: the table holds one row.
    one boolean PRIMARY KEY DEFAULT true CHECK (one),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    epoch bigint NOT NULL DEFAULT 1 CHECK (epoch >= 1),
    -- Set in a database restored by db-restore-new-host.sh; cleared by `plane advance`. While
    -- set, the worker changes nothing in Incus.
    advance_required boolean NOT NULL DEFAULT false,
    advanced_at timestamptz,
    advanced_by text
);

INSERT INTO plane DEFAULT VALUES;
