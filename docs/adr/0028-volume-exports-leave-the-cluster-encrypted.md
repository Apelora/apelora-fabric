# ADR 0028 — Volume backups leave the cluster as encrypted exports: a mounted directory first, then an object store

Status: **accepted** (2026-12-12, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-12

## Context

A volume backup today is a copy in the `backup` pool on another member of the same cluster
(tier 1 in [GLOBAL-FABRIC §5](../architecture/GLOBAL-FABRIC.md#5-backups-and-recovery)).
Application data never leaves the cluster: losing the cluster, its storage or its site loses
every copy (enterprise readiness review, item A13). [ADR 0024](0024-enterprise-roadmap-decisions.md)
decision 15 orders the targets: a mounted directory first, then an object store with
write-once retention, then another sector. Decision 8 says secrets reach programs as files.

What is already in place:

- backups are `volume.backup` jobs that copy a volume, through a short-lived snapshot, into
  the backup pool, recorded in `volume_backups`, and restores are `volume.restore` jobs that
  copy a backup over its stopped volume after a dry run and a typed name;
- the worker reaches Incus with the restricted deploy identity, and every change it sends is
  fenced by its job lease (A6) and by the plane record (ADR 0027);
- Apelora's own database dumps are encrypted with the `age` tool to public recipients only
  (`APELORA_BACKUP_AGE_RECIPIENTS`, [database backup runbook](../runbooks/apelora-database-backup.md));
  the private key stays with the organisation and is used only to restore.

Incus can turn a custom volume into a portable archive and back through its documented REST
API: `POST /1.0/storage-pools/<pool>/volumes/custom/<volume>/backups` makes the archive on the
volume's member, `GET …/backups/<name>/export` downloads it, and
`POST /1.0/storage-pools/<pool>/volumes/custom` with the archive as an
`application/octet-stream` body makes a new volume from it (API extension
`custom_volume_backup`). A restricted project refuses the first call unless an administrator
sets `restricted.backups=allow`.

## Decision

1. **What is exported is a recorded backup copy, not the live volume.** An export reads the
   copy a `volume.backup` job made. That copy is one point in time and is attached to nothing,
   so exporting it never slows the application or races its writes. A person exports a backup
   with `POST …/volumes/{volume}/backups/{backup}/export`. With `APELORA_EXPORT_SCHEDULED=1`,
   every scheduled backup is exported after it is taken.
2. **The worker runs the export, through Incus's REST API only.** A `volume.export` job:
   1. asks Incus for an archive of the backup copy (`volume_only`, not optimised, so any pool
      driver can import it; `gzip`; it expires after 24 hours in case the job never deletes it);
   2. streams it from `…/export` straight into the encryption, so the unencrypted archive is never
      written to a disk by Apelora;
   3. deletes the archive in Incus, whatever happened.
   Incus's own upload to a backup target is not used: it would send the archive unencrypted and
   put the store's credentials in Incus.
3. **Encryption is the age format, to public recipients, made by the `age` program.** The
   worker runs `age --encrypt -r <recipient>…`, one `-r` per recipient it read and checked
   from the file, and pipes the archive through it; the file is not read again, so what is
   recorded is what the export was encrypted to. Only public
   recipients are configured (`APELORA_EXPORT_AGE_RECIPIENTS`, a file of `age1…` lines in the
   same format as `APELORA_BACKUP_AGE_RECIPIENTS`). The worker refuses a recipients file that
   holds a private key, or holds no `age1…` line. The private key never reaches Apelora: the
   organisation keeps it and uses it only to restore. The `age` program is the reference
   implementation (BSD-3-Clause) that operators already install for the database dumps and use
   to decrypt; no Rust dependency is added. The Rust implementation would add about 80 crates
   (localisation and post-quantum stacks) for one primitive, which the tree does not need.
   The recipient type is whatever the organisation's `age-keygen` makes: X25519 keys
   (`age1…`) or, from recent versions of the program, post-quantum hybrid keys (`age1pq1…`;
   the lab's age 1.4.0 makes these by default). The `age` on the worker host must know the
   type; if it does not, every export fails with age's own message, and nothing is written.
4. **Integrity: two checksums, a manifest, and Apelora's record.** For each export the worker
   records:
   - the SHA-256 of the encrypted file, computed from the bytes it wrote, in a `.sha256` file
     (`sha256sum -c` format), so the storage can be checked without the key;
   - the SHA-256 and size of the archive before encryption;
   - a `.json` manifest: the export's id, application, module, volume, backup, the time the
     backup was taken and the time it was exported, the archive's format, both checksums and
     sizes, and the recipients.
   The same facts go into the table `volume_exports`. The age format authenticates every chunk,
   so decryption fails on a changed or cut-off file. It does not say who encrypted: anyone with
   the public recipient can make a valid file. So a restore checks the decrypted archive
   against the checksum in Apelora's database, not only the one in the manifest beside it.
5. **Naming and layout in the directory.** Under `APELORA_EXPORT_DIR`:
   `<application>/<volume>/<backup>.<export id, first 8 hex>.tar.gz.age`, with `.sha256` and
   `.json` beside it. Directories are made with mode `0700`, files with `0600`. Names come
   from Incus names Apelora checked, never from input taken as a path.
6. **Writes are all or nothing.** The encrypted file is written as `.<name>.partial` in the
   same directory, synced, renamed into place, then the checksum file and the manifest are
   written the same way, and the directory is synced. A manifest therefore means a complete
   export. A retried attempt removes its own partial file first. A failed write (a full disk,
   a lost mount) removes the partial file and fails the attempt with the reason: *the export
   directory is full* for `ENOSPC`.
7. **A mounted directory must prove it is the mounted target.** The administrator creates an
   empty file `.apelora-export-target` on the mounted storage. The worker refuses to export when
   the directory lacks it, so a share that is not mounted does not fill the member's own disk
   with exports.
8. **Retention.** `APELORA_EXPORT_KEEP` (default `0`: keep all) keeps that many of each volume's
   exports in the directory. After a successful export, the oldest ones Apelora recorded beyond
   that number are deleted, their three files only, and each deletion is audited and marked in
   the record (`pruned_at`), which stays. Files Apelora did not write are never touched. With
   `0` the organisation's own retention on the storage decides.
9. **Restore from an export: the organisation decrypts, Apelora checks and imports.**
   1. An operator, on a machine that holds the private key, checks the `.sha256` and decrypts
      the file with `age --decrypt`.
   2. They copy the archive into the worker's import directory, `APELORA_IMPORT_DIR`: a
      directory on the worker's own disk, mode `0700`, that only the worker's account reads.
   3. `POST …/volumes/{volume}/exports/{export}/import`, with the export's file name typed
      again, queues a `volume.import` job. The worker opens the archive it expects by name
      (never a path from the request, never through a link), checks its size and SHA-256
      against the export's record, and refuses to import anything else. It also refuses a
      file that anyone but its owner could change (a mode other than `0600`-like, a second hard
      link, or an import directory others can write): the worker can read it, so its owner is
      the worker's user or root, and nobody else can swap its content between the check and the
      upload.
   4. Incus makes a new volume from the archive in the backup pool, on another member than the
      volume's, through the documented import call. The worker labels it as the application's
      backup of the volume, records it in `volume_backups` (`imported_from` names the export),
      and deletes the archive from the import directory.
   5. The existing restore (dry run, typed name, safety backup, `volume.restore`) brings that
      copy back into the module's volume, or it stays available as one more backup.
   The unencrypted archive exists only on the operator's machine and briefly in the worker's
   import directory. The alternatives put the private key in Apelora (see Alternatives).
10. **Permissions and audit.** (Amendment 3 gives exporting and importing permissions of
    their own, `volume.export` and `volume.import`, and changes the approval targets.)
    - Exporting needs `application.operate`, like backing up: the file is encrypted to the
      organisation's key, so the person who asks for it cannot read it. Data leaves the
      cluster, so where a policy asks for approvals of `application.operate`, an export needs
      one, for the target `<project>/<volume>/backups/<backup>/export`.
    - Importing needs `application.operate` and an approval where a policy asks for one, like a
      restore: it creates a volume from a file on the worker's host. Its approval target is
      `<project>/<volume>/exports/<export>/import`, so an approval granted for an import
      cannot be spent on a restore of the same volume (target `<project>/<volume>`).
    - Listing exports needs `application.view`.
    - Audited: `application.volume.export.requested` and `application.volume.import.requested`
      (with the job, in the request's transaction), `application.volume.exported` (file, sizes,
      checksums, recipients), `application.volume.export.pruned` and
      `application.volume.imported`, each written by the worker with its record.
11. **The project must allow Incus backups.** A project Apelora creates now gets
    `restricted.backups=allow` (it was `block`, when backups were only copies). An existing
    project needs an Incus administrator to set it once. Until then an export fails with
    Incus's refusal and the job says which setting is missing.

### Later slice: an object store with write-once retention

Designed here and built in amendment 1 below. The same archive, encryption, checksums and
manifest go to an S3-compatible object store instead of a directory:

- The worker uploads the encrypted stream itself, in parts, through `apelora_tls::outbound`,
  and the manifest and checksum as objects next to it. Incus never sees the store.
- The bucket must have object lock on. Each object is written with compliance-mode retention
  until a date (`APELORA_EXPORT_RETAIN_DAYS`), so nobody, Apelora included, can delete or
  change it before then. The worker checks the bucket's lock settings before the first upload
  and refuses a bucket without them.
- The store's access key and secret reach the worker as files (ADR 0024 decision 8), are
  never logged, and give write access to that bucket only. Apelora does no pruning there:
  retention expires the objects.
- Integrity: the upload carries a SHA-256 checksum per part and for the whole object, and the
  worker reads the object's checksum back before it records the export.
- Restore is the same as for a directory: the operator downloads and decrypts, Apelora checks
  and imports.

## Amendment 1 (2026-12-12): the object store is built

Status: **accepted** (owner's standing instruction: decide by best practice and record it).

1. **The client is our own, over the HTTP stack already in the tree.** The worker needs eight
   calls: read the bucket's object lock settings, start, send a part of, complete and abandon an
   upload in parts, write a small object, and read an object's size, checksum and retention
   back. It signs them itself with signature version 4 (HMAC-SHA256 over a canonical request;
   the whole client, with its documentation, is about 900 lines in `services/deployment-worker/src/objectstore.rs`) and
   sends them with
   `reqwest` built through `apelora_tls::outbound`, like every other outbound client. The
   signing uses `hmac` and `sha2`, already used by the worker for webhooks, and `base64`, already
   used by the control plane and the Incus adapter: no new package enters `Cargo.lock` (only the
   worker's list of dependencies there gains `base64`), and `cargo deny check` passes. Rejected:
   - *the SDK published for the protocol*: it brings its own HTTP and TLS stack and many crates,
     so outbound TLS would no longer go through the one trust bundle, and the tree would grow by
     far more than the eight calls need;
   - *a general object store crate*: also many crates and features we would not use, and it
     hides the per-part checksums and the retention headers this design depends on.
   The signer is checked against signatures another, widely used implementation computed for
   the same made-up inputs, and the client against a real S3-compatible store with object lock.
2. **Settings.** `APELORA_EXPORT_STORE_URL` (`https://host[:port]`; `http://` only to a
   loopback address, for a gateway on the same host; requests name the bucket in the path),
   `APELORA_EXPORT_STORE_BUCKET`, `APELORA_EXPORT_STORE_REGION` (default `us-east-1`),
   `APELORA_EXPORT_STORE_ACCESS_KEY_FILE`, `APELORA_EXPORT_STORE_SECRET_KEY_FILE` and
   `APELORA_EXPORT_RETAIN_DAYS` (1 to 36 500). Exports go to one place: the services refuse to
   start with both `APELORA_EXPORT_DIR` and `APELORA_EXPORT_STORE_URL`. `APELORA_EXPORT_KEEP`
   above 0 is refused with a store: retention keeps exports there, and the bucket's own expiry
   rule removes them afterwards.
3. **Credentials as files.** Both files are read for each export, so a replaced key is used by
   the next one. The worker refuses a file that is not a regular file, that every user of the
   host may read or change, that is empty, or that holds more than one word, and its errors name
   the setting and the path, never the content. The secret is used only to sign: it is never
   sent, logged, written to the database or shown, and the client's debug output omits it.
4. **Object lock, checked twice.** At start the worker asks the bucket for its object lock
   settings and refuses to start when the bucket says it has none (an unreachable store is only
   logged). Each export asks again before Incus is asked for the archive, and fails without
   writing anything when the answer is no.
5. **Writing.** The object key is the directory layout's path:
   `<application>/<volume>/<backup>.<id>.tar.gz.age`. The encrypted stream is sent in parts of
   at least 16 MiB, sized from the archive's length so that it fits in fewer than 10 000 parts
   (at most 512 MiB each; 64 MiB when Incus gives no length). One part is held in memory at a
   time. The upload is started with SHA-256 as its checksum algorithm and with compliance-mode
   retention until *now + `APELORA_EXPORT_RETAIN_DAYS`*, to the second; each part carries its
   SHA-256, and the completion lists each part's checksum. A failed part or completion abandons
   the upload, so no parts stay behind.
6. **Reading back before recording.** After the completion the worker reads the object's
   size and SHA-256 (the store's checksum of the part checksums) and compares them with what it
   sent, then reads the object's retention and requires compliance mode until at least the date
   it asked for. Only then does it write the `.sha256` and `.json` objects, with the same
   retention, and record the export (`target = object-store`, the bucket, the object's version
   and the retention date; migration `0044_expand_volume_export_retention`). The manifest gains
   an `objectStore` part with the bucket, key, version, lock mode, retention date and the
   checksum of the parts.
7. **What cannot be undone.** Once an upload completes, nobody can delete the object before its
   retention ends. If a check after that fails, the job fails and says that the object stays in
   the bucket, unrecorded, until then. A retried export writes a new version under the same key;
   the earlier one stays until its retention ends. That is the price of write-once storage.
8. **Restore.** The operator downloads the version the export recorded (`versionId` in the
   list of exports and in the manifest), checks it against the `.sha256` object, decrypts it
   where the private key is, and continues as for a directory (decision 9).
9. **Evidence (2026-12-12).** MOCK VERIFIED: the worker's jobs against a stand-in store that
   keeps versions and refuses deletes, with a bucket without object lock, a refused part, a
   wrong or missing checksum, retention in governance mode, and credentials others may read.
   CONTRACT VERIFIED: the client against a real S3-compatible store with object lock run
   locally (two parts, the store's checksum equal to ours, compliance retention read back; the
   store refused to delete the version and to shorten its retention, and a write to the same
   name made a new version while the export's version stayed). REAL INCUS TESTED: the lab drill
   (`scripts/test-cluster/export-drill.sh run object-store`) exported a 40 MiB volume backup to
   that store in three parts, showed the same refusals, downloaded and decrypted it, imported it
   and restored the volume with its data.

## Amendment 2 (2026-12-13): a store over https, with the organisation's own authority

Status: **accepted** (owner's standing instruction: decide by best practice and record it).

Amendment 1 was proven only over plain http on a loopback address. Real stores are https, and
an organisation's own store often has a certificate from the organisation's own authority.

1. **The authority goes in `APELORA_CA_BUNDLE`; no setting of its own.** The worker builds the
   store's client through the trust bundle every outbound connection uses (ADR 0019): the
   system's authorities plus the PEM file `APELORA_CA_BUNDLE` names, read and checked when the
   worker starts (a file that is missing, holds no certificate or holds a private key stops
   the start). That already gives the worker the authority, so nothing is added. Rejected:
   - *`APELORA_EXPORT_STORE_CA_FILE`, replacing the bundle for the store only* (as
     `APELORA_MAAS_CA` does for MAAS). It would be one more file to keep current, and the
     authority that signs an organisation's store is the one the bundle exists for. It would
     help only an organisation that trusts an authority for its store and for nothing else,
     which nobody has asked for; it can be added then without changing this one.
   - *Trusting the store's own certificate (a pin).* Every renewal would stop the exports
     until someone changed the setting.
2. **A refused certificate says which setting fixes it.** The TLS library's words
   (`invalid peer certificate: UnknownIssuer`, reported as *could not be reached*) are replaced
   by: an authority the worker does not trust names `APELORA_CA_BUNDLE`; a certificate that
   does not name the store's host names the host and `APELORA_EXPORT_STORE_URL`; an expired
   one says so. The cause is found in the error's chain (`apelora_tls::certificate_refusal`),
   not by matching text.
3. **A refused certificate does not stop the worker.** As for a store that cannot be reached,
   the worker logs it at start and each export fails with the reason. Stopping would also stop
   the worker's other duties (replicas, recovery) because of the export target.
4. **Evidence (2026-12-13).** MOCK VERIFIED: a store on loopback behind TLS with a certificate
   from a throwaway authority made in the test: refused without the authority (the message
   names `APELORA_CA_BUNDLE`), accepted with it as a bundle file, and refused for a certificate
   that names another host although its authority is trusted
   (`objectstore_tests.rs`). CONTRACT VERIFIED: the ignored contract test
   (`tests/object_store.rs`) against a real S3-compatible store with object lock served over
   https with a certificate for `localhost` from a throwaway authority given in
   `APELORA_CA_BUNDLE`: the same two refusals, then the whole write-once contract of
   amendment 1. The lab drill's result over https is in current state. A store rented from a
   provider has not been tried.

## Amendment 3 (2026-12-13): exporting and importing are permissions of their own, and a policy can ask for approval of them

Status: **accepted** (owner's standing instruction: decide by best practice and record it).

Decision 10 made an export and an import need `application.operate` and an approval "where a
policy asks". No policy could ask: an approval policy names permissions, it may name only those
whose every route asks for an approval (`authz::POLICY_APPROVALS`), and `application.operate`
also starts, stops, restarts and backs up, whose routes ask for none. Saving a policy on it was
refused with `400 approval_not_enforceable`, so the guard in both routes never fired and an
organisation could not make sending data out of the cluster, or bringing an export back, need a
second person.

1. **Two permissions: `volume.export` and `volume.import`** (tenant class, floor application).
   `POST …/backups/{backup}/export` needs `volume.export` and `POST …/exports/{export}/import`
   needs `volume.import`, instead of `application.operate`. One permission per action is the
   access model's rule, and it fits the risk: an export is the one action that sends an
   application's data out of the cluster, so an organisation can now let someone restart an
   application without letting them export it. Listing exports still needs `application.view`;
   backing up and restoring still need `application.operate`.
2. **Nobody loses access.** Every predefined role that holds `application.operate` (Application
   Operator, Project Administrator, Organization Owner, Platform Super Admin) holds both. Migration
   `0045_expand_volume_export_permissions` adds both to every custom role that holds
   `application.operate`. An older token role (`deploy`) maps both to the same legacy permission as
   `application.operate`. Programs built before the migration grant nothing for permission ids
   they do not know, so the previous release runs on the new schema unchanged.
3. **A policy may name them.** Both routes call the approval guard with their own permission, so
   both are listed in `authz::POLICY_APPROVALS`, and `GET /api/v1/identity/permissions` marks
   them `approvalPolicy`. An approval policy with `{"actions": ["volume.export",
   "volume.import"]}` makes every export and import a person asks for wait for another person.
4. **The targets name the application.** An export's approval target is
   `volume:<application>/<volume>/<backup>` and an import's is
   `volume:<application>/<volume>/<export id>` (they were `<project>/<volume>/…` while nothing
   could ask for them). An approval is spent on that one backup's export or that one export's
   import, and the permission in it keeps an export's approval from being spent on an import or a
   restore.
5. **Requests and decisions are judged on the application,** as for terminal sessions. Every
   tenant permission's approval is: the request needs `approval.request` and the action itself on
   the application the target names, and the decision `approval.grant` there, so an operator of a
   project can ask and an owner of its organisation can approve, without a platform role. A target
   that names no application the caller may see is refused. `GET /api/v1/approvals` sends a person
   who may approve for some applications the open requests on those, and the Fabric Console offers
   them **Approve** and **Reject**.
6. **Audit is unchanged in kind.** The request (`approval.request`), the decision
   (`approval.grant` or `approval.reject`) and the export or import request
   (`application.volume.export.requested`, `application.volume.import.requested`, whose `detail`
   names the `approval` spent) are written as for every other approved action. A spent, foreign or
   mismatched approval is refused with `409 approval_invalid` and audited as `access.denied`.
7. **Scheduled exports are not asked for.** With `APELORA_EXPORT_SCHEDULED=1` the worker exports
   every scheduled backup without a request. Whoever runs Apelora turned that on, for every
   volume, and the export goes to the same place, encrypted to the same keys; a policy covers the
   exports people ask for.
8. **In the Console,** the export and import steps request the approval in place when the server
   answers `approval_required`, show its state as another person decides, and send it once it is
   approved.

Rejected:

- *Make `application.operate` approvable*: every start, stop, restart and backup would have to
  ask, or a policy on it would cover only some of its routes and fail open for the rest.
- *Policies that name sub-actions of a permission*: a second vocabulary next to the permission
  catalogue, with its own checks for requests and grants, for what one permission each already
  expresses.

Evidence (2026-12-13): MOCK VERIFIED through the real router and PostgreSQL
(`exports_tests::export_and_import_can_be_made_to_ask_for_another_persons_approval`,
`exporting_and_importing_need_their_own_permissions`, the migration test in
`crates/persistence`), and in a real browser against a control plane on the simulated cluster
with the deployment worker writing to a local export directory: an Application Operator's export
and then import each answered `approval_required`, were requested in place, approved by the
organisation's owner in Policies & approvals → Approvals, and went ahead; the audit trail holds the
request, the grant and the export or import with the approval's id. Not tried on Incus.

## Consequences

- Application data can leave the cluster, encrypted, and come back into it after the cluster
  that made it is gone, provided this plane's database (with the export records) is restored
  first.
- The worker's host needs the `age` program when exports are on. The worker checks for it at
  start and refuses to start without it.
- Each export needs space for one compressed archive on the member that holds the backup copy,
  in Incus's backup storage, until the job deletes it.
- An import needs the archive on the worker's disk, unencrypted, until the job deletes it. The
  runbook says to copy it there just before the import and to use a directory only the worker
  reads.
- `restricted.backups=allow` lets any identity that may use the project, not only Apelora's
  worker, create Incus backups of its instances and volumes and download them unencrypted.
  For Apelora's own identities that adds nothing they could not already read; an organisation
  that gives other identities access to the project should know it. Each archive Apelora
  makes is unencrypted on the member's disk, in Incus's backup storage, until the job deletes
  it (it also expires after a day): the member's disk must be trusted as much as the volume
  itself already is.
- A scheduled export is queued without a request audit row (no person asked for it); the
  scheduled backup it follows and the export's completion are audited.
- The export directory is the organisation's. Apelora prunes only what it wrote, and only when
  told to.

## Alternatives

- **Encrypt inside the worker with the Rust `age` crate.** No program to install, but about 80
  new crates, and the decrypting side would still be the `age` program.
- **Use Incus's own upload to a backup target.** One call, but the archive leaves the member
  unencrypted and the store's credentials live in Incus.
- **Export the live volume.** Saves the copy step, but reads a volume in use, and the export
  would not match any backup Apelora recorded.
- **Give the worker the private key for restores.** One step fewer, but the key that opens
  every export would sit on the host that writes them, so whoever takes that host reads every
  export.
- **Have Apelora generate a key pair per restore, and the operator re-encrypt to it.** Keeps the
  archive encrypted until the worker reads it, but puts a private key in Apelora's database and
  adds a step that is easy to get wrong.
- **Stream the archive in through the API.** No file on the worker's disk, but the API would
  carry gigabytes per request and do long work inline, which the API never does.

## Related

- [ADR 0003](0003-incus-identities-and-cluster-join.md): the deploy identity.
- [ADR 0012](0012-tenancy-on-incus-projects.md): the project's restrictions.
- [ADR 0024](0024-enterprise-roadmap-decisions.md), decisions 8 and 15.
- [ADR 0026](0026-jobs-run-side-by-side-recovery-first.md): one job per volume at a time.
- [Volumes runbook](../runbooks/volumes.md): exporting and restoring from an export, to a
  directory or an object store.
