-- SPDX-License-Identifier: AGPL-3.0-only
-- An Online member whose sanlock no longer holds the shared pool's lease it used to have: when
-- that was first and last seen. Nothing on the pool can start on that member until the lease is
-- taken again (alert member-storage-lost). Both are empty while it holds the lease.
ALTER TABLE member_lock_hosts
    ADD COLUMN lost_at      timestamptz,
    ADD COLUMN lost_seen_at timestamptz;
