-- SPDX-License-Identifier: AGPL-3.0-only
-- Job retention: the worker holding the `job-retention` lease deletes finished jobs (and, by
-- cascade, their attempts) older than APELORA_JOB_RETENTION_DAYS, oldest first, in small
-- batches. This index finds them without reading the whole table; queued and running jobs are
-- not in it.
CREATE INDEX jobs_finished ON jobs (updated_at) WHERE status IN ('succeeded', 'failed', 'cancelled');
