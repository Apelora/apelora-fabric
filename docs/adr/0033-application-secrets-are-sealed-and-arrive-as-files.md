# ADR 0033 — An application's secrets are sealed in the database and arrive as files before it starts

Status: **accepted** (2026-12-25, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-25

## Context

A module that needs a password cannot be deployed properly. The design holds a reference name, the
instance receives that name in `environment.SECRET_*`, and nothing holds the secret itself. So the
catalog has no deployable database (enterprise readiness review, item B3).
[ADR 0024](0024-enterprise-roadmap-decisions.md), decision 8, sets the first form: built in, with a
key file, and secrets reach programs as files, never as settings.

What shapes the design:

- A program such as a database reads its password in its first second. A file that arrives after the
  start is too late.
- Incus writes a file into a container that is stopped. Tried on the test cluster on 2026-12-25 with
  the PostgreSQL 18 image: a file with mode `0400`, owned by the database's user, was written before
  the first start. The database then accepted that password and refused another one. The password was
  not in the instance's configuration, and the file was still there after a restart.
- Incus writes files into a virtual machine only through an agent that runs inside it.
- Anybody who may read an instance's configuration reads its environment.

## Decision

1. **A secret belongs to one application** and has a name there. Two applications never share one, so
   the right to deploy one application gives nothing of another.
2. **The API never returns a value.** It sets, replaces, generates and removes a secret, and lists
   names, versions, who changed them and when. A generated value is shown to nobody.
3. **Envelope encryption with AES-256-GCM.** Each version of a secret has a data key of its own. A
   key-encryption key wraps that data key. Both are bound to the application, the secret and the
   version, so a row copied to another place does not open.
4. **The key-encryption key comes from a file,** `APELORA_SECRET_KEY_FILE`, one key of 32 bytes in
   base64 on each line. The first line seals. Every line opens, so a new key goes on top and the old
   one stays until everything is sealed again. A key's id is the start of its SHA-256. A file that
   every user of the host can read is refused.
5. **The control plane and the worker have the file.** The control plane seals and never opens. The
   worker opens a secret only to deliver it. (Accounts at registries are the exception:
   [ADR 0035](0035-registry-accounts-belong-to-an-organisation.md).) Without the file everything else works, and setting a
   secret answers `503 secret_store_not_configured`.
6. **A deployment names secrets and never holds them.** An instance's specification lists the secret,
   the file's name and the user who may read it. Jobs, plans, the audit trail and Incus see that list.
7. **The worker writes the files between creating and starting an instance,** as
   `/etc/apelora/secrets/<file>`, mode `0400`, and again after every rebuild. What an instance is
   made from (`user.apelora.spec`) has a part for its secrets. That part says `pending` until the
   files are written, and nobody can start the instance through Apelora while it does. So an
   interrupted job goes on where it stopped. The worker opens the secrets before it creates or stops
   anything: a secret that is missing leaves a running instance running. The mark also keeps what the
   instance had before. When Incus answers that a rebuild did not happen, and the old files are still
   there, the mark is taken back and the instance starts as it was.
8. **An instance gets the newest version when it is made or rebuilt.** What is recorded for a version
   is its number and a part of the hash of its wrapped key, so a value that is set after an older
   copy of the database was restored is never taken for the one before. Replacing a secret marks the
   instances that have the older one as outdated, and the next deployment replaces them one at a time.
9. **Virtual machines cannot have secrets yet.** The deployment is refused before anything is created.
10. **Managing secrets is a permission of its own,** `application.secret.manage`, on the application.
    The built-in roles that may deploy an application have it.

## Consequences

- Losing the key file loses every secret. It must be backed up apart from the database, whose backups
  hold only sealed values.
- The file is on the instance's own disk in clear, as it would be for a program installed by hand.
  Somebody with a terminal in the instance as root reads it, and so does somebody with the server's
  disk unless that is encrypted.
- Whoever may deploy an application can deploy an image of their own into it that reads its secrets.
  A deployment is code that runs with the application's rights, here as everywhere. An application
  whose secrets some of its deployers must not know has to be split in two.
- A database reads its first password only when it makes its files. Replacing the secret later does not
  change the password inside the database. The guide must say so.
- The previous release ignores the new table. It does not know secrets, so it must not deploy an
  application that uses them.

## Alternatives

- **Environment variables.** Everybody who may read the instance's configuration reads them, and Incus
  keeps them in its database.
- **A file in memory (`tmpfs`).** It would not be on the disk, but it can be written only once the
  instance runs. The program would start first and fail.
- **Seal with a public key, so that the control plane could never open a secret.** Better if the
  control plane is taken over. It needs a second kind of key to make, keep and renew. The control plane
  never opens one now, so this can come later without changing the API.
- **An outside secret manager from the start.** Every installation would need one more system. It stays
  possible behind the same API (review item C5).

## Amendment 1: secrets for programs people install

The first version gave secrets only to catalog images that read them. A Linux module has no such
image: its program is put there by its owner, and it could not sign in to a database whose password
was generated, because nobody can read that password.

1. **A Linux container class has a setting that lists names** (`runtime.secretNames` names it). Each
   name becomes a file of the same name in `/etc/apelora/secrets`, owned by root, mode 0400.
2. **The value typed there is never repeated** in an error: somebody may have typed the secret.
3. **A change of the list restarts the module and keeps its disk**, by the same steps as a new value.
   Writing the files while it runs was not chosen: a program that read the old value goes on with it,
   and one rule for every module is easier to know.
4. **Virtual machines still have none** (decision 9).
