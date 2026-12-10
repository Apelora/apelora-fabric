---
name: release-management
description: Cut and publish Apelora Fabric releases — version tags (v0.1.0-alpha.N, -beta.N, -rc.N, final), the release workflow (checks, artefacts, checksums, provenance, notes), and what to update before tagging. Use when the owner asks for a release, after a major update lands on main, or when changing .github/workflows/release.yml.
---

# Release management

**Read first:** `docs/development/RELEASING.md` (versions, steps, recovery) and `.github/workflows/release.yml`.

## Rules

| Area | Rule |
|---|---|
| Versions | `vMAJOR.MINOR.PATCH` with an optional `-alpha.N`, `-beta.N` or `-rc.N`; `N` counts up and never repeats; a tag is never moved or reused |
| Cadence | An alpha after each major update on `main` (phase slice, security fix, new capability, install change) — not for every small fix |
| Gate | Tag only a commit on `main` whose CI passed; the workflow refuses anything else |
| Pre-releases | alpha, beta and rc tags publish at once as pre-releases; a final version stops as a draft for a maintainer |
| Artefacts | Each service (both architectures) and screen on its own, plus `apelora-install-files-<tag>.tar.gz` (units, NGINX files, backup scripts, install guide); SHA-256 checksums (`SHA256SUMS-services-<arch>`, `SHA256SUMS-apps`), build-provenance attestation; nothing else is attached. Packed by `scripts/release/package.sh` (run it locally to list an archive; CI packs the apps and install files on every frontend change) |
| Version | The build sets `APELORA_VERSION` (tag without `v`) and `APELORA_BUILD_COMMIT`; programs report it (`apelora_domain::VERSION`: health, system, support bundle, metrics, `--version`) and the build step fails if `--version` disagrees. Local builds report `0.0.0-dev` |
| Bundles | Signed bundles (`bundle.sh`, `upgrade.sh`) are not published: key custody is not yet decided (RELEASING.md). Do not add a signing secret to the workflow without the owner's decision |
| Notes | Generated from commit subjects since the previous tag: write subjects that say what changed for whom |
| Before tagging | `docs/architecture/current-state.md` describes the version; anything pinned to a version (e.g. the default tag in `scripts/test-cluster/install-units.sh`) is updated in the same commit |
| Permission | Publishing is outward-facing: tag only when the owner asked for releases or approved this one |
| Workflow changes | Actions pinned by commit hash with the version in a comment; least-privilege `permissions` per job; `actionlint` passes (it runs in CI) |

## Procedure

1. `git switch main && git pull --ff-only`; confirm CI on `HEAD` passed (`gh run list --workflow ci.yml --commit "$(git rev-parse HEAD)"`).
2. Pick the next tag: `git tag --list 'v*' --sort=-v:refname | head -3`.
3. `git tag -a "$TAG" -m "Apelora $TAG" && git push origin "$TAG"`; watch `release.yml`.
4. Verify: `gh release view "$TAG"`, download the assets, check `SHA256SUMS-*`, `gh attestation verify <archive> --repo Apelora/apelora-fabric`, list `apelora-install-files-$TAG.tar.gz`.
5. If the version changes behaviour an existing installation relies on (migrations, permissions, refused settings), add an *Upgrading from the previous version* section to the top of the notes (`gh release edit "$TAG" --notes-file …`).
6. Tell the owner the release link and what it contains.

## Acceptance

- The release exists with every archive for both architectures, the install-files archive, the checksum files and the notes.
- Checksums match and the attestation verifies.
- Failures are reported plainly; a broken published pre-release is marked in its notes and superseded, never deleted.
