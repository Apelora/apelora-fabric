-- SPDX-License-Identifier: AGPL-3.0-only
-- T2 and T10. Run with psql against the test plane's dedicated database.
-- Count attempts that ended in [since, until). Keep outcomes separate: a quick
-- refusal is not a fast sync. A retried job can appear under several outcomes.
\set ON_ERROR_STOP on
SELECT j.kind, a.outcome, count(*) AS attempts, count(DISTINCT j.id) AS jobs,
       round(extract(epoch FROM percentile_disc(0.95)
           WITHIN GROUP (ORDER BY a.ended_at - a.started_at)) * 1000) AS p95_attempt_ms,
       round(extract(epoch FROM percentile_disc(0.95)
           WITHIN GROUP (ORDER BY a.ended_at - j.created_at)
           FILTER (WHERE a.outcome = 'succeeded')) * 1000) AS p95_to_success_ms
FROM job_attempts a JOIN jobs j ON j.id = a.job_id
WHERE a.ended_at >= :'since'::timestamptz AND a.ended_at < :'until'::timestamptz
  AND j.kind IN ('instance.create', 'network.sync')
GROUP BY j.kind, a.outcome
ORDER BY j.kind, a.outcome;
