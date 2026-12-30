# Releasing

Apelora Fabric is released from `main` by pushing a version tag. The release workflow (`.github/workflows/release.yml`) builds every service and screen on its own, for x86-64 and ARM64, one archive of the files an installation needs, and one upgrade bundle per architecture, with SHA-256 checksums and a build-provenance attestation, and publishes them on GitHub. A maintainer then signs the bundles on their own machine ([Sign Apelora's release bundles](RELEASE-SIGNING.md)).

## What a release holds

| Asset | What is in it |
|---|---|
| `apelora-control-plane-<tag>-linux-<arch>.tar.gz` | The control plane, `LICENSE`, `README.md` |
| `apelora-deployment-worker-<tag>-linux-<arch>.tar.gz` | The worker and `apelora-dns` (the name resolver it copies into applications), `LICENSE`, `README.md` |
| `apelora-desktop-tunnel-<tag>-linux-<arch>.tar.gz` | The remote desktop tunnel, `LICENSE`, `README.md` |
| `apelora-bundle-<tag>-<arch>.tar.gz` | The upgrade bundle that `scripts/ops/upgrade.sh` installs ([ADR 0010](../adr/0010-disconnected-installations.md)): in one `apelora-bundle-<tag>-<arch>/` directory, `files/` (the install files below, for `apelora-upgrade.sh`), `bin/` (the control plane, the worker, `apelora-dns`), `web/studio` and `web/console` (the same files as the screens' archives), the database migrations, the documentation, licence notices, a software inventory, `BUILD-INFO` and `SHA256SUMS`. Built by `scripts/release/bundle.sh --unsigned --prebuilt` in each architecture's services job. Published **unsigned** |
| `apelora-bundle-<tag>-<arch>.sig` | The signature of that bundle's `SHA256SUMS`, made by a maintainer with `scripts/release/sign.sh` after the release is published. Not there until a maintainer has signed |
| `SHA256SUMS-services-<arch>` | Checksums of the three service archives and the bundle, one file per architecture (`x86_64`, `aarch64`) |
| `apelora-studio-<tag>.tar.gz`, `apelora-fabric-console-<tag>.tar.gz` | Each screen's built files, unpacked into its web root |
| `apelora-install-files-<tag>.tar.gz` | At their repository paths: the systemd units and timers (`infra/systemd/`), the NGINX files (`infra/serve/`), the database backup scripts (`scripts/ops/db-*`, `wal-*`), the upgrade scripts (`scripts/ops/apelora-upgrade.sh`, `scripts/ops/upgrade.sh`, `scripts/release/verify.sh`), the install guide and `LICENSE` |
| `SHA256SUMS-apps` | Checksums of the three architecture-independent archives |
| `<archive>.cdx.json` | The parts list (SBOM) of each archive with programs or screens: every package it was built from, with version, licence, checksum and what needs what, in CycloneDX 1.6 JSON. The same list for the bundle is inside it, under its signature (`inventory/sbom.cdx.json`) |
| `SHA256SUMS-sbom` | Checksums of the parts lists |

Nothing else is attached. Every archive and parts list has a build-provenance attestation; the signatures do not. `scripts/release/package.sh` packs the service, screen and install-files archives; to see what an archive holds without tagging, build and pack locally:

```sh
APELORA_VERSION=0.1.0-alpha.99 npm run build
APELORA_RELEASE_OUT=/tmp/apelora-pack bash scripts/release/package.sh apps v0.1.0-alpha.99
tar -tzf /tmp/apelora-pack/apelora-install-files-v0.1.0-alpha.99.tar.gz
```

`services` works the same way after `cargo build --release` (`package.sh services <tag> <arch>`). CI packs the screens and the install files on every change to the apps or to `scripts/release/`. A bundle like the workflow's, after both builds: `APELORA_RELEASE_VERSION=v0.1.0-alpha.99 APELORA_RELEASE_NAME=apelora-bundle-v0.1.0-alpha.99-$(uname -m) bash scripts/release/bundle.sh --unsigned --prebuilt`.

**The version the programs report.** The workflow builds with `APELORA_VERSION` set to the tag without its `v`, and `APELORA_BUILD_COMMIT` set to the commit. The programs report that version in `GET /api/v1/health`, `GET /api/v1/system`, the support bundle, the `apelora_build_info` metric and `--version`; the Console's licence page shows it too (`apelora_domain::VERSION`, `scripts/licenses/notices.mjs`). The build step fails if `--version` disagrees with the tag. A build without `APELORA_VERSION` reports the workspace version with `-dev` (`0.0.0-dev`). Releases up to `v0.1.0-alpha.12` report `0.0.0`.

## Versions

| Tag | Meaning | What the workflow does |
|---|---|---|
| `v0.1.0-alpha.N` | Work in progress: features still arriving, interfaces may change | Publishes a **pre-release** at once |
| `v0.1.0-beta.N` | Feature-complete for the version; fixes only | Publishes a **pre-release** at once |
| `v0.1.0-rc.N` | A candidate we would ship unchanged | Publishes a **pre-release** at once |
| `v0.1.0` | A release | Creates a **draft**; a maintainer reviews and publishes it |

`N` counts up from 1 and never repeats. A tag is never moved or reused: a mistake gets the next number.

**When to cut an alpha.** After each major update lands on `main` with CI green: a phase slice, a security fix, a new capability someone can try, or a change to how Apelora is installed. Small fixes wait for the next one.

## Steps

1. **`main` is green.** The tagged commit must be on `main`, and its CI run must have passed (the workflow checks both and stops otherwise).
2. **What works today is current.** `docs/architecture/current-state.md` describes this version; anything the install guide or scripts pin to a version (for example the default tag in `scripts/test-cluster/install-units.sh`) is updated in the same commit. Its list **API changes in the next release that clients must make** names every breaking change: CI's *API compatibility* job fails otherwise ([CI](CI.md#api-compatibility)). Save the detected changes for the notes now, while the previous tag is still the newest: `node scripts/api/check-compat.mjs --markdown > /tmp/apelora-api-changes.md`.
3. **Tag and push.**

   ```sh
   git switch main && git pull --ff-only
   TAG=v0.1.0-alpha.N                       # the next number
   git tag -a "$TAG" -m "Apelora $TAG"
   git push origin "$TAG"
   ```

4. **Watch the run.** `gh run watch --repo Apelora/apelora-fabric "$(gh run list --repo Apelora/apelora-fabric --workflow release.yml --limit 1 --json databaseId --jq '.[0].databaseId')"`
5. **Check what was published.**

   ```sh
   gh release view "$TAG" --repo Apelora/apelora-fabric
   gh release download "$TAG" --repo Apelora/apelora-fabric --dir /tmp/apelora-$TAG
   cd /tmp/apelora-$TAG && shasum -a 256 -c SHA256SUMS-apps
   gh attestation verify apelora-studio-$TAG.tar.gz --repo Apelora/apelora-fabric
   tar -tzf apelora-install-files-$TAG.tar.gz
   tar -xzf apelora-control-plane-$TAG-linux-x86_64.tar.gz && file apelora-control-plane-$TAG-linux-x86_64/apelora-control-plane
   ```

   The install files list the two service units, the three NGINX files, the upgrade scripts (`scripts/ops/upgrade.sh`, `scripts/release/verify.sh`) and the install guide. On an x86-64 Linux machine, `apelora-control-plane --version` from that archive prints `apelora-control-plane` and the tag without its `v`.

   `gh attestation` needs GitHub CLI 2.49 or later; older versions print their command list instead. With an older one, at least confirm each archive has its attestation on record: `gh api "repos/Apelora/apelora-fabric/attestations/sha256:$(shasum -a 256 <archive> | cut -d' ' -f1)" -q '.attestations | length'` (1 or more). That does not check the signature; use a current `gh` for that.

   The bundles are listed too: `apelora-bundle-$TAG-x86_64.tar.gz` and `apelora-bundle-$TAG-aarch64.tar.gz`, each with a line in its `SHA256SUMS-services-<arch>`, and no `.sig` yet.

6. **Sign the bundles.** On your own machine, with the release signing key on its hardware security key, follow [Sign a release](RELEASE-SIGNING.md#3-sign-a-release): `bash scripts/release/sign.sh "$TAG"` (a dry run that checks and signs), then `bash scripts/release/sign.sh "$TAG" --apply`, which uploads `apelora-bundle-$TAG-<arch>.sig`. A pre-release is public as soon as the workflow ends, and its bundles stay unsigned, so refused by `upgrade.sh`, until you do this; do it the same day. For a final version, sign while it is still a draft.
7. **A final version** (`v0.1.0`) stops as a draft: read the notes, open the assets, check that both `.sig` files are there, then `gh release edit "$TAG" --draft=false --repo Apelora/apelora-fabric`.

## Release notes

The workflow writes them from the commit subjects since the previous version tag, with a link to the full comparison, how to install that version, and how to check the downloads. Write commit subjects so they read well in that list: what changed, for whom.

When a version changes something an existing installation relies on (a database migration that changes behaviour, a permission, a refused setting), add an **Upgrading from the previous version** section at the top once the release is published: what changes at first start and what an administrator must do. Then `gh release edit "$TAG" --notes-file notes.md --repo Apelora/apelora-fabric`.

**Schema changes.** Every migration names its kind ([ADR 0025](../adr/0025-schema-changes-expand-then-contract.md), [changing the schema](SCHEMA-CHANGES.md)). List the new ones with `git diff --name-only --diff-filter=A <previous-tag> HEAD -- crates/persistence/migrations`. If one of them is a contract (`_contract_after_<m>_`), the **Upgrading from the previous version** section names the releases that refuse the new schema (those without migration `<m>`), says that the services of those releases must be stopped before `migrate`, and that going back to them needs the backup. With expand migrations only, it may say that the previous release keeps running on the new schema and can be put back without a restore. A release up to v0.1.0-alpha.16 refuses every newer schema, so the first release with the rule still says to restore when going back to alpha.16 or earlier. CI's `previous-release` job ran the previous release on this release's schema; its result on the tagged commit is the evidence. The first beta also turns `APELORA_DATABASE_MIGRATE_ON_START` off by default (ADR 0023, point 6); its notes must say so.

**API changes.** Until the first beta, `/api/v1` may break clients, and every release that does says so ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 7):

1. Before tagging, CI's *API compatibility* job has passed on the commit, so current-state's list **API changes in the next release that clients must make** names every change the API document shows.
2. Add an **API changes clients must make** section to the notes, next to *Upgrading from the previous version*. Copy the list from current-state: it says what a client must change.
3. Check it against `/tmp/apelora-api-changes.md` from step 2 of the release, which lists what the document shows, per operation. If you did not save it, run the report on the tagged commit against the previous tag: `git switch --detach "$TAG" && node scripts/api/check-compat.mjs --markdown --base <previous tag>`.
4. After the release is published, empty the list in current-state in the next commit on `main`. Keep the heading and the paragraph that says how to list a change. The new tag is now the baseline, so the list starts again for the next release.

From the first beta the API is frozen: a breaking change fails CI unless what it removes was deprecated long enough ([CI](CI.md#api-compatibility)). Deprecations and removals are still listed in the notes.

## Signed bundles: a maintainer signs offline

The owner chose option B of the three that were weighed ([ADR 0010](../adr/0010-disconnected-installations.md), its amendment on who signs published bundles).

- **CI builds, a person signs.** The release workflow builds each architecture's bundle unsigned, with its checksum and attestation, and holds no signing key. A maintainer checks each bundle's checksum and attestation on their own machine, signs its `SHA256SUMS` with `ssh-keygen -Y sign -n apelora-release`, checks the result with `verify.sh`, and uploads the signature as `apelora-bundle-<tag>-<arch>.sig`. `scripts/release/sign.sh` does all of it ([Sign Apelora's release bundles](RELEASE-SIGNING.md)).
- **The key.** An `ed25519-sk` key on a hardware security key, made with `ssh-keygen -t ed25519-sk -O resident -O application=ssh:apelora-release`, with a backup key on a second security key. It is never in CI, on a server or in this repository. `sign.sh`, like `bundle.sh`, refuses a key inside the repository.
- **The public keys** are published in `SECURITY.md` and in the install guide's [Trust the release keys](../guides/installing-apelora.md#trust-the-release-keys), as `allowed_signers` lines between `apelora-release-signers` markers. Until the owner makes the keys, both hold placeholders containing `PLACEHOLDER-NOT-A-KEY`: `verify.sh` refuses them, `sign.sh` will not sign while `SECURITY.md` holds them, and `scripts/release/test-sign.sh` (CI, every change) checks that the two copies agree and that each line is either a marked placeholder or a key that parses.
- **Administrators** download the bundle and its `.sig` side by side. `verify.sh` and `upgrade.sh` check the signature against their `allowed_signers` file before anything is unpacked, and refuse a bundle without one with a message that says where to get it.

What was weighed:

| Option | How it works | Why not chosen, or why chosen |
|---|---|---|
| A. The key is a CI secret | A protected release job signs with a key from an environment secret | Not chosen: the workflow would hold a secret, anyone who can change it or a compromised action in that job could sign, and a leak means every installation changes its `allowed_signers` |
| **B. A maintainer signs offline** | CI builds unsigned; a maintainer checks the attestation and signs with a hardware-backed key | **Chosen:** the key is never on a runner or online, and final versions already stop for a maintainer. The cost is a manual step after each release, so a pre-release's bundles are unsigned until it is done |
| C. No key: use the attestations | Check the build-provenance attestation instead of a signature | Not chosen: checking an attestation offline needs trust material fetched beforehand, and it trusts GitHub's signing service instead of a key the project holds |

Revisit A if bundles must be signed the moment every pre-release is published.

## If a release goes wrong

- **Only the *Publish* job failed, with an error from GitHub itself** (an HTTP 5xx in its log): check that `gh release view "$TAG"` finds no release, then run that job again for the same tag with `gh run rerun <run id> --failed`. The archives are already built.
- **The workflow failed before publishing:** fix on `main`, then tag the next number. Delete the failed tag only if nothing was published: `git push origin :refs/tags/$TAG`.
- **A published pre-release is broken:** do not delete it (someone may have downloaded it). Withdraw it at once, by putting "withdrawn" in its title: `gh release edit "$TAG" --title "Apelora $TAG (withdrawn)"`. [`apelora-upgrade`](../runbooks/upgrade-apelora.md) skips a release with that word in its title, and its nightly timer leaves every release alone for three days, so installations do not take it. Then say why in its notes (`--notes-file …`) and publish the next number.
