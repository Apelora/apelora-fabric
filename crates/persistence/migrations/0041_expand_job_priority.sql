-- SPDX-License-Identifier: AGPL-3.0-only
-- Job priority (ADR 0026): workers claim the lowest number first. 0 is recovery (bringing lost
-- replicas and instances back, re-syncing networks after a change of placement), 1 is everything
-- else. The range leaves room for classes we may add later without another constraint change.
ALTER TABLE jobs ADD COLUMN priority smallint NOT NULL DEFAULT 1
    CHECK (priority BETWEEN 0 AND 9);

-- Recovery jobs already queued or running when this runs keep their place at the front.
UPDATE jobs SET priority = 0
WHERE kind = 'instance.recover' AND status IN ('pending', 'running');

-- The claim reads queued jobs in this order.
CREATE INDEX jobs_runnable ON jobs (priority, run_after, created_at) WHERE status = 'pending';
