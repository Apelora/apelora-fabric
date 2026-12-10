# ADR 0010 — Installations without internet access (air-gapped and disconnected)

Status: **accepted; image mirrors, their preflight and Console page, the signed release bundle, the offline-update runbook and the blocked-egress lab profile built; amended 2026-12-10: published bundles are built unsigned by CI and signed offline by a maintainer (below); the lab run with egress blocked is still to do** · Date: 2026-10-21 · Checklist: [disconnected installations](../architecture/DISCONNECTED.md)

## Context

Many of the organisations Apelora is for run their servers without internet access:
- by policy (defence, government, critical infrastructure, regulated finance and health);
- by location (ships, remote sites, edge locations with intermittent links).

Some are fully air-gapped (no network path out at all). Others are disconnected only sometimes, or allow outbound access to a short approved list.

Apelora must install, run, update and recover in all of these, with every feature working. "Works offline" cannot be an afterthought: one hidden download (an image, a font, a key set, a licence check) breaks the whole installation.

## Decision

1. **Nothing at run time needs the internet.**
   - The control plane, the worker, the Console and the Studio make no outbound calls except to systems the operator configures: Incus, PostgreSQL, identity providers, directories, image mirrors.
   - There is no telemetry, no licence check and no call home.
   - The browser apps load nothing from outside their own origin: no web fonts, scripts or style sheets from content networks. Module logos are bundled.
2. **Images come from mirrors the installation runs.**
   - `APELORA_IMAGE_MIRRORS` maps each upstream image server (simplestreams or OCI registry) to a local mirror.
   - `APELORA_IMAGE_SERVERS=mirrors-only` refuses every server that is not a mirror, so a design cannot pull from outside even by mistake.
   - Pins (fingerprints and digests) are kept, so a mirror must serve exactly the pinned image.
   - Applied at the one place every instance is created (the adapter), in both services.
3. **Identity works inside.** Local accounts and directory sign-in (ADR 0007) need no outside service. Identity providers can be internal ones. Token verification keys are fetched from the configured provider only.
4. **Releases are offline bundles.** Each Apelora release is published as one archive:
   - the binaries and the built web apps;
   - database migrations;
   - a software bill of materials;
   - licence notices;
   - checksums and a signature;
   - the documentation.

   It is carried in on approved media, verified, then installed. Updates are the same bundle; migrations run on start, as today.
5. **Supporting content is mirrored, not fetched:**
   - operating-system packages for the servers;
   - Incus and OVN packages;
   - images;
   - vulnerability data for the scanners the operator uses.

   Apelora documents what to mirror and how to check it. It never installs packages itself.
6. **Time, names and certificates are local.**
   - NTP from inside the site.
   - DNS from inside.
   - An internal certificate authority for the API, Incus and OVN. No automatic public certificate issuance is assumed; certificate expiry is shown in the Console as today.
7. **The lab proves it.** A test profile runs the disposable cluster with outbound traffic blocked (except to the mirror). The real-Incus tests must pass there before a release is called disconnected-ready.

## Consequences

- Operators set up mirrors before the first deployment. The Console's preflight checks that every image server the catalog uses is reachable through a mirror and that mirrors-only mode is on when the installation says it is disconnected.
- Module classes keep naming their upstream image servers (so designs are portable); each installation decides where images actually come from.
- Some features depend on what the operator mirrors: a new module class needs its image in the mirror first.
- Built (2026-10-21):
  - the preflight check: every image server the catalog's deployable classes use (from the generated `packages/module-catalog/catalog-images.json`), whether a mirror covers it or mirrors-only would refuse it, and whether each mirror answers (probed over HTTPS at most once a minute; upstream servers are never contacted); `GET /api/v1/image-mirrors` (`cluster.view`). CONTRACT VERIFIED.
  - Fabric Console → Administration → Image mirrors (read-only). MOCK VERIFIED.
  - the release bundle and its signature: `scripts/release/bundle.sh` (OpenSSH signature with a key the operator provides; it refuses to sign without one) and `scripts/release/verify.sh` (offline). Built, signed and verified locally with a throwaway key.
  - the [offline-update runbook](../runbooks/offline-update.md). Not yet carried out on an installation.
  - the blocked-egress lab profile: `scripts/test-cluster/egress.sh`. Its rules pass `nft --check` on the four members.
- Work left:
  - run the real-Incus tests with egress blocked and a mirror in the lab (point 7);
  - a published release made this way (no tag or release yet), and its bundles signed with the project key (see the amendment below).

## Amendment (2026-12-10): who signs published bundles

Point 4 says each release is a signed bundle, but not who holds the key. Until now no published release carried a bundle, because that was not decided. The owner decided:

1. **CI builds each bundle unsigned.** The release workflow builds `apelora-bundle-<tag>-<arch>.tar.gz` per architecture with `scripts/release/bundle.sh --unsigned --prebuilt`, from the same programs and screens as the release's other archives. Its checksum is in `SHA256SUMS-services-<arch>`, and it gets a build-provenance attestation like every archive. The workflow holds no signing key.
2. **A maintainer signs offline.** On their own machine, `scripts/release/sign.sh <tag>` downloads each bundle, checks its checksum and its attestation (built by `release.yml` in this repository, at this tag, on a GitHub-hosted runner), signs the bundle's `SHA256SUMS` with `ssh-keygen -Y sign -n apelora-release`, checks the whole bundle with `verify.sh`, and with `--apply` uploads `apelora-bundle-<tag>-<arch>.sig` to the release. Nothing is signed unless both checks pass.
3. **The key is hardware-backed.** An `ed25519-sk` key on a security key (`ssh-keygen -t ed25519-sk -O resident -O application=ssh:apelora-release`), with a backup key on a second one. It is never in CI, on a server or in the repository.
4. **The public keys are published twice,** in `SECURITY.md` and in the install guide, as `allowed_signers` lines. A test (`scripts/release/test-sign.sh`) keeps the two copies the same. Until the keys exist, both hold a marked placeholder that `verify.sh` refuses.
5. **The signature is detached.** `verify.sh` and `upgrade.sh` take the archive with its `.sig` next to it (or given as an argument), as well as a bundle signed inside by `bundle.sh`. From an archive, only `SHA256SUMS` is unpacked before its signature is checked; `upgrade.sh` checks its own copy, so the files it installs are the files checked. An unsigned bundle is refused, and the message says where to get the signature.

Consequences:

- The release workflow stays free of secrets. A compromised workflow or action can publish a bad bundle, but cannot sign it; `sign.sh` refuses a bundle whose attestation or checksum does not match.
- Signing is a manual step after every release. A pre-release is public at once, and its bundles are refused by `upgrade.sh` until a maintainer signs them. A final version stops as a draft, so it is signed before it is published.
- Administrators trust a key the project holds, not GitHub's signing service, and the check works offline.
- Replacing or withdrawing a key changes every installation's `allowed_signers` file. The procedure is in [release signing](../development/RELEASE-SIGNING.md).

Rejected for now: a signing key as a CI secret in a protected environment (every pre-release signed at once, but a secret in the workflow), and using the attestations instead of a key (no key to hold, but an offline check needs trust material fetched beforehand, and it trusts GitHub's signing service). [RELEASING.md](../development/RELEASING.md#signed-bundles-a-maintainer-signs-offline) records the comparison.

## Alternatives considered

- **A proxy that allows only approved destinations.** Useful where policy permits it, but it is still an outbound path, which many air-gapped sites forbid. Mirrors work in both cases.
- **Rewriting image servers in the catalog per installation.** Simpler, but designs exported from one installation would not run in another, and a missed class would silently reach out.
