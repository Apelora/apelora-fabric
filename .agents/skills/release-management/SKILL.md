---
name: release-management
description: Cut and publish Apelora Fabric releases — version tags (v0.1.0-alpha.N, -beta.N, -rc.N, final), the release workflow (checks, artefacts, checksums, provenance, notes), and what to update before tagging. Use when the owner asks for a release, after a major update lands on main, or when changing .github/workflows/release.yml.
---

# Release management

**Read first:** `docs/development/RELEASING.md` (versions, steps, recovery), `docs/development/RELEASE-SIGNING.md` (the signing key and `sign.sh`) and `.github/workflows/release.yml`.

## Rules

| Area | Rule |
|---|---|
| Versions | `vMAJOR.MINOR.PATCH` with an optional `-alpha.N`, `-beta.N` or `-rc.N`; `N` counts up and never repeats; a tag is never moved or reused |
| Cadence | An alpha after each major update on `main` (phase slice, security fix, new capability, install change) — not for every small fix |
| Gate | Tag only a commit on `main` whose CI passed; the workflow refuses anything else |
| Pre-releases | alpha, beta and rc tags publish at once as pre-releases; a final version stops as a draft for a maintainer |
| Artefacts | Each service (both architectures) and screen on its own, `apelora-install-files-<tag>.tar.gz` (units, NGINX files, backup and upgrade scripts, install guide; the list is `scripts/release/install-files.sh`, and the bundle carries the same files in `files/` for `apelora-upgrade.sh`, ADR 0030), and per architecture the upgrade bundle `apelora-bundle-<tag>-<arch>.tar.gz` (built unsigned by `bundle.sh --unsigned --prebuilt` in the services job, with the screens from the apps job); SHA-256 checksums (`SHA256SUMS-services-<arch>` covers the bundle, `SHA256SUMS-apps`), build-provenance attestation; `<archive>.cdx.json` (SBOM, CycloneDX 1.6, `scripts/release/sbom.mjs`) for each archive except the install files, with `SHA256SUMS-sbom`; nothing else is attached by the workflow. Packed by `scripts/release/package.sh` (run it locally to list an archive; CI packs the apps and install files on every frontend change) |
| Version | The build sets `APELORA_VERSION` (tag without `v`) and `APELORA_BUILD_COMMIT`; programs report it (`apelora_domain::VERSION`: health, system, support bundle, metrics, `--version`) and the build step fails if `--version` disagrees. Local builds report `0.0.0-dev` |
| Bundles | Decided 2026-12-10 (ADR 0010 amendment, option B): CI publishes bundles unsigned; a maintainer signs them offline with `scripts/release/sign.sh <tag>` (checks checksum and attestation first, `ssh-keygen -Y sign -n apelora-release` with a hardware `ed25519-sk` key, `verify.sh`, then `--apply` uploads `apelora-bundle-<tag>-<arch>.sig`). Never add a signing key or secret to CI. An agent never signs and never holds the key: signing is the owner's or a maintainer's step |
| Release keys | Published as `allowed_signers` lines between `apelora-release-signers` markers in `SECURITY.md` and the install guide's *Trust the release keys*; the two must match (`scripts/release/test-sign.sh`, CI). Until the owner makes the key they are placeholders containing `PLACEHOLDER-NOT-A-KEY`; never replace them with a key you made |
| Notes | Generated from commit subjects since the previous tag: write subjects that say what changed for whom |
| API changes | Before the first beta every breaking API change goes into the notes (ADR 0024, decision 7). CI's `api-compatibility` job makes sure current-state's *API changes in the next release that clients must make* names each one; before tagging, save `node scripts/api/check-compat.mjs --markdown` (the detected changes per operation, against the previous tag); after publishing, add an *API changes clients must make* section from that list, then empty the list in the next commit (heading and how-to paragraph stay). From the first beta the job fails on any breaking change that was not deprecated long enough |
| Before tagging | `docs/architecture/current-state.md` describes the version; anything pinned to a version (e.g. the default tag in `scripts/test-cluster/install-units.sh`) is updated in the same commit |
| Permission | Publishing is outward-facing: tag only when the owner asked for releases or approved this one |
| Workflow changes | Actions pinned by commit hash with the version in a comment; least-privilege `permissions` per job; `actionlint` passes (it runs in CI) |

## Procedure

1. `git switch main && git pull --ff-only`; confirm CI on `HEAD` passed (`gh run list --workflow ci.yml --commit "$(git rev-parse HEAD)"`).
2. Pick the next tag: `git tag --list 'v*' --sort=-v:refname | head -3` (git sorts `v0.1.0` before `v0.1.0-rc.1`; `scripts/api/check-compat.mjs` orders tags itself). Save the API changes for the notes while the previous tag is still the newest: `node scripts/api/check-compat.mjs --markdown > /tmp/apelora-api-changes.md`.
3. `git tag -a "$TAG" -m "Apelora $TAG" && git push origin "$TAG"`; watch `release.yml`.
4. Verify: `gh release view "$TAG"`, download the assets, check `SHA256SUMS-*`, `gh attestation verify <archive> --repo Apelora/apelora-fabric`, list `apelora-install-files-$TAG.tar.gz`; both `apelora-bundle-$TAG-<arch>.tar.gz` are there and listed in their `SHA256SUMS-services-<arch>`.
5. If the version changes behaviour an existing installation relies on (migrations, permissions, refused settings), add an *Upgrading from the previous version* section to the top of the notes (`gh release edit "$TAG" --notes-file …`). If current-state lists API changes clients must make, add them as their own section, checked against `/tmp/apelora-api-changes.md`; then empty that list on `main` (RELEASING.md, *Release notes*).
6. Tell the owner the release link, what it contains, and that its bundles wait for a signature: the owner (or a maintainer) runs `bash scripts/release/sign.sh "$TAG"` and then `--apply` with the hardware key (RELEASE-SIGNING.md, section 3). For a final version, that happens before the draft is published.
7. Record the checks (archives, checksums, attestations, `BUILD-INFO`'s commit, alert-rule count) in `current-state.md` next to the earlier releases', push, and update the website (technical-writing skill, step 8): when the OpenAPI document changed since the last import, record the API examples first, and give the recorder a disposable setup for any new operation it cannot run yet rather than listing it as unavailable.

## Acceptance

- The release exists with every archive for both architectures, the install-files archive, both upgrade bundles, the checksum files and the notes.
- Checksums match and the attestation verifies.
- Signing is reported as its own state: "bundles published, not yet signed" until both `apelora-bundle-<tag>-<arch>.sig` are on the release, and `verify.sh` against the keys in `SECURITY.md` prints `VERIFIED` for each after signing. A final version is not published while a `.sig` is missing.
- Failures are reported plainly; a broken published pre-release is marked in its notes and superseded, never deleted.
