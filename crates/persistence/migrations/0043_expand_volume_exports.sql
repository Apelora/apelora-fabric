-- SPDX-License-Identifier: AGPL-3.0-only
-- Volume backups exported out of the cluster, encrypted (enterprise review A13, ADR 0028). One
-- row per export a `volume.export` job finished; the id is the job's. The checksums are what a
-- restore checks the decrypted archive against: the manifest beside the file is not enough,
-- because anyone with the public recipient can encrypt a file. A pruned export keeps its row.
CREATE TABLE volume_exports (
    id               uuid PRIMARY KEY,
    application_id   uuid NOT NULL REFERENCES applications(id) ON DELETE RESTRICT,
    project          text NOT NULL,
    module           text NOT NULL,
    -- The volume (Incus name) and the backup copy that was exported.
    source           text NOT NULL,
    backup           text NOT NULL,
    backup_taken_at  timestamptz NOT NULL,
    size_mib         integer NOT NULL CHECK (size_mib > 0),
    -- Where it went: `directory`, and the encrypted file's path under the export directory.
    target           text NOT NULL DEFAULT 'directory',
    location         text NOT NULL,
    -- The archive Incus made, before encryption.
    archive_bytes    bigint NOT NULL CHECK (archive_bytes >= 0),
    archive_sha256   text NOT NULL,
    -- The encrypted file as written.
    encrypted_bytes  bigint NOT NULL CHECK (encrypted_bytes >= 0),
    encrypted_sha256 text NOT NULL,
    -- The public age recipients it was encrypted to.
    recipients       text[] NOT NULL,
    scheduled        boolean NOT NULL DEFAULT false,
    created_at       timestamptz NOT NULL DEFAULT now(),
    -- Set when retention deleted the files (APELORA_EXPORT_KEEP).
    pruned_at        timestamptz,
    UNIQUE (target, location)
);
CREATE INDEX volume_exports_source ON volume_exports (application_id, source, created_at);

-- A backup copy made from an export (`volume.import`) names it.
ALTER TABLE volume_backups ADD COLUMN imported_from uuid;
