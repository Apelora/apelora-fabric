-- SPDX-License-Identifier: AGPL-3.0-only
-- Volume exports to an object store with write-once retention (ADR 0028 amendment 1). An export
-- there has `target = 'object-store'`, its object key in `location`, the bucket, the version the
-- store gave the encrypted object, and the date its compliance-mode retention ends. Exports to a
-- directory leave the three columns empty. Only adds nullable columns: the previous release
-- keeps writing directory exports without them.
ALTER TABLE volume_exports
    ADD COLUMN bucket         text,
    ADD COLUMN object_version text,
    ADD COLUMN retain_until   timestamptz;
