# Releasing

Apelora Fabric is released from `main` by pushing a version tag. The release workflow (`.github/workflows/release.yml`) builds every service and screen on its own, for x86-64 and ARM64, plus one archive of the files an installation needs, with SHA-256 checksums and a build-provenance attestation, and publishes them on GitHub.

## What a release holds

| Asset | What is in it |
|---|---|
| `apelora-control-plane-<tag>-linux-<arch>.tar.gz` | The control plane, `LICENSE`, `README.md` |
| `apelora-deployment-worker-<tag>-linux-<arch>.tar.gz` | The worker and `apelora-dns` (the name resolver it copies into applications), `LICENSE`, `README.md` |
| `apelora-desktop-tunnel-<tag>-linux-<arch>.tar.gz` | The remote desktop tunnel, `LICENSE`, `README.md` |
| `SHA256SUMS-services-<arch>` | Checksums of the three archives above, one file per architecture (`x86_64`, `aarch64`) |
| `apelora-studio-<tag>.tar.gz`, `apelora-fabric-console-<tag>.tar.gz` | Each screen's built files, unpacked into its web root |
| `apelora-install-files-<tag>.tar.gz` | At their repository paths: the systemd units and timers (`infra/systemd/`), the NGINX files (`infra/serve/`), the database backup scripts (`scripts/ops/db-*`, `wal-*`), the install guide and `LICENSE` |
| `SHA256SUMS-apps` | Checksums of the three architecture-independent archives |

Nothing else is attached. Every archive has a build-provenance attestation. `scripts/release/package.sh` packs them; to see what an archive holds without tagging, build and pack locally:

```sh
APELORA_VERSION=0.1.0-alpha.99 npm run build
APELORA_RELEASE_OUT=/tmp/apelora-pack bash scripts/release/package.sh apps v0.1.0-alpha.99
tar -tzf /tmp/apelora-pack/apelora-install-files-v0.1.0-alpha.99.tar.gz
```

`services` works the same way after `cargo build --release` (`package.sh services <tag> <arch>`). CI packs the screens and the install files on every change to the apps or to `scripts/release/`.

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
2. **What works today is current.** `docs/architecture/current-state.md` describes this version; anything the install guide or scripts pin to a version (for example the default tag in `scripts/test-cluster/install-units.sh`) is updated in the same commit.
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

   The install files list the two service units, the three NGINX files and the install guide. On an x86-64 Linux machine, `apelora-control-plane --version` from that archive prints `apelora-control-plane` and the tag without its `v`.

   `gh attestation` needs GitHub CLI 2.49 or later; older versions print their command list instead. With an older one, at least confirm each archive has its attestation on record: `gh api "repos/Apelora/apelora-fabric/attestations/sha256:$(shasum -a 256 <archive> | cut -d' ' -f1)" -q '.attestations | length'` (1 or more). That does not check the signature; use a current `gh` for that.

6. **A final version** (`v0.1.0`) stops as a draft: read the notes, open the assets, then `gh release edit "$TAG" --draft=false --repo Apelora/apelora-fabric`.

## Release notes

The workflow writes them from the commit subjects since the previous version tag, with a link to the full comparison, how to install that version, and how to check the downloads. Write commit subjects so they read well in that list: what changed, for whom.

When a version changes something an existing installation relies on (a database migration that changes behaviour, a permission, a refused setting), add an **Upgrading from the previous version** section at the top once the release is published: what changes at first start and what an administrator must do. Then `gh release edit "$TAG" --notes-file notes.md --repo Apelora/apelora-fabric`.

## Not yet decided: signed bundles in releases

`scripts/ops/upgrade.sh` installs only a signed bundle (`scripts/release/bundle.sh`, checked by `scripts/release/verify.sh`, [ADR 0010](../adr/0010-disconnected-installations.md)), and releases do not publish one. Until they do, installations upgrade by hand from the release archives ([Upgrading Apelora](../guides/installing-apelora.md#upgrading-apelora)), and the offline runbook says so.

**The key.** A bundle is signed with an OpenSSH private key (`ssh-keygen -Y sign`, namespace `apelora-release`), given to `bundle.sh` as `APELORA_RELEASE_SIGNING_KEY`. `bundle.sh` never creates a key and refuses one inside the repository. No project key exists yet: no public key is published for administrators' `allowed_signers` files, and none is stored anywhere in CI. Publishing signed bundles first needs the owner to decide who holds that key and where.

| Option | How it works | For | Against |
|---|---|---|---|
| **A. The key is a CI secret** | A release job in a protected environment (required reviewer, tags only) builds `bundle.sh` per architecture and signs with the key from an environment secret | Every release gets its bundles with no manual step; pre-releases stay automatic | The release workflow then holds a secret, against its rule of "no secrets beyond the workflow's own token". Anyone who can change the workflow, or a compromised action in that job, can sign. A leak means rotating the key in every installation's `allowed_signers` |
| **B. A maintainer signs offline** | CI builds each bundle unsigned, with its checksum and attestation. A maintainer checks the attestation, signs `SHA256SUMS` on a machine that is not online (or with a hardware-backed `sk-ssh-ed25519` key), and attaches the signature | The key is never on a runner or online. It fits final versions, which already stop as drafts for a maintainer | A manual step on every release, so a pre-release's bundle arrives late or not at all. `verify.sh` and `upgrade.sh` expect the signature inside the bundle, so they would have to accept a signature file next to it (or the maintainer repacks, and the attestation then covers the unsigned archive only) |
| **C. No key: use the attestations** | Drop the OpenSSH signature for published bundles and check the build-provenance attestation the release already makes | Nothing to hold or rotate; one trust path for archives and bundles | Checking an attestation without internet access needs trust material fetched beforehand, and it trusts GitHub's signing service instead of a key the organisation holds. That changes ADR 0010's model and `verify.sh` |

**Recommendation, for the owner to decide:** B for now, with a hardware-backed key held by the maintainers who already publish final versions, and its public key published in `SECURITY.md` and the install guide. It keeps the release workflow free of secrets. Revisit A if bundles are wanted for every pre-release.

## If a release goes wrong

- **The workflow failed before publishing:** fix on `main`, then tag the next number. Delete the failed tag only if nothing was published: `git push origin :refs/tags/$TAG`.
- **A published pre-release is broken:** do not delete it (someone may have downloaded it). Mark it in its notes (`gh release edit "$TAG" --notes-file …`), then publish the next number.
