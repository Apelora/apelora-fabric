# Sign Apelora's release bundles

This page is for the maintainers who sign releases. It covers making the release signing key, publishing its public half, signing each release's upgrade bundles, and replacing or withdrawing a key. When you finish section 3, administrators can install the release with `scripts/ops/upgrade.sh`, which refuses a bundle without a valid signature.

How it works, in short: the release workflow builds one upgrade bundle per architecture, `apelora-bundle-<tag>-<arch>.tar.gz`, and publishes it unsigned, with its checksum and a build-provenance attestation. A maintainer then checks the bundle on their own machine, signs the list of checksums inside it with a key held on a hardware security key, and attaches the signature to the release as `apelora-bundle-<tag>-<arch>.sig`. The signing key never goes to CI, to a server or to this repository ([ADR 0010](../adr/0010-disconnected-installations.md), its amendment on who signs published bundles).

## Before you start

- You publish releases: you can upload files to a release of `Apelora/apelora-fabric`.
- Two hardware security keys that support FIDO2 and Ed25519 (`ed25519-sk`). One is for daily use. The other is the backup and is kept somewhere else.
- A workstation with:
  - OpenSSH 8.2 or later (`ssh -V`). On macOS, the system's OpenSSH does not talk to security keys: install OpenSSH from Homebrew (`brew install openssh`) and check that `which ssh-keygen` names Homebrew's.
  - The GitHub CLI 2.49 or later (`gh --version`), signed in (`gh auth status`).
  - A checkout of this repository, up to date with `main`.
  - `tar`, and `sha256sum` or `shasum`.
- For section 1: a PIN set on each security key, with its maker's tool.

## 1. Make the keys

Do this once, for the first key and its backup.

1. **Choose where the key files go,** outside the repository. A security key's private half never leaves the device: the file `ssh-keygen` writes is only a *key handle* that points at it.

   ```sh
   KEYDIR=~/.ssh/apelora-release
   mkdir -p "$KEYDIR" && chmod 700 "$KEYDIR"
   ```

2. **Insert the first security key and make the daily key:**

   ```sh
   ssh-keygen -t ed25519-sk -O resident -O application=ssh:apelora-release -C apelora-release-1 -f "$KEYDIR/release-1"
   ```

   Enter the security key's PIN and touch it when it blinks. Set no passphrase: the PIN and the touch protect the key. You should see `Your public key has been saved in …/release-1.pub`.
3. **Swap in the second security key and make the backup key:**

   ```sh
   ssh-keygen -t ed25519-sk -O resident -O application=ssh:apelora-release -C apelora-release-2 -f "$KEYDIR/release-2"
   ```

4. **Record the two fingerprints** in your password manager, with the date and which device holds which key:

   ```sh
   ssh-keygen -l -f "$KEYDIR/release-1.pub"
   ssh-keygen -l -f "$KEYDIR/release-2.pub"
   ```

5. **Put the backup security key away,** somewhere other than the daily one.

`-O resident` stores the key handle on the security key itself, so you can recover the handle file on a new machine (see Details). `-O application=ssh:apelora-release` gives the key a name of its own on the device, apart from any SSH login key.

## 2. Publish the public keys

Administrators trust exactly the keys listed in two places: `SECURITY.md`, and the install guide's **Trust the release keys** step (`docs/guides/installing-apelora.md`). Both hold the same block between the `apelora-release-signers` markers. Until you publish, the block holds placeholders that contain `PLACEHOLDER-NOT-A-KEY`. `verify.sh` refuses a file that holds them, and `sign.sh` refuses to sign while `SECURITY.md` holds them.

1. **Print the two lines to publish:**

   ```sh
   for n in 1 2; do
     printf 'apelora-release-%s namespaces="apelora-release" %s\n' "$n" "$(cut -d' ' -f1,2 "$KEYDIR/release-$n.pub")"
   done
   ```

   Each line starts with the key's name, then `namespaces="apelora-release"`, then `sk-ssh-ed25519@openssh.com AAAA…`.
2. **Replace the two placeholder lines** in `SECURITY.md` with those lines, inside the fenced block between `<!-- apelora-release-signers:start -->` and `<!-- apelora-release-signers:end -->`. Change nothing else in the block.
3. **Make the same change in the install guide,** in the block under **Trust the release keys**.
4. **Edit the paragraph above each block.** Remove the sentence that says no key is published yet.
5. **Run the check:**

   ```sh
   bash scripts/release/test-sign.sh
   ```

   You should see `PASS  the install guide shows the same keys as SECURITY.md`, `PASS  published key parses: apelora-release-1 sk-ssh-ed25519@openssh.com` and the same for `apelora-release-2`, then `signing self-test: all checks passed`. CI runs the same check on every change.
6. **Commit and push to `main`,** then update the website so that its copy of the install guide shows the keys too. Administrators compare the two copies.

## 3. Sign a release

Do this after every release is published: at once for a pre-release, and for a final version before you publish the draft. Until you do, the release's bundles have no signature, and `upgrade.sh` refuses them.

1. **Set the release and the key:**

   ```sh
   TAG=v0.1.0-alpha.13
   export APELORA_RELEASE_SIGNING_KEY=~/.ssh/apelora-release/release-1
   git switch main && git pull --ff-only
   REPO_DIR=$(git rev-parse --show-toplevel)
   ```

   Insert the daily security key.
2. **Run the dry run:**

   ```sh
   bash scripts/release/sign.sh "$TAG"
   ```

   For each bundle, the script downloads it and checks it against `SHA256SUMS-services-<arch>`, then checks its attestation: it must have been built by `.github/workflows/release.yml` in this repository, at this tag, on a GitHub-hosted runner. It signs only after both checks pass. When it says `signing SHA256SUMS`, touch the security key. It then checks the whole bundle with `verify.sh` against the keys in `SECURITY.md`. You should see, for each architecture, `checksum matches`, `attestation verified`, `VERIFIED: <n> files match SHA256SUMS, signed by apelora-release-1 (apelora-release)`, and at the end `Dry run: 2 signature(s) made and checked, nothing uploaded`.
3. **Stop if any line starts with `sign:`.** It names what failed. Do not sign that release by other means (see If something goes wrong).
4. **Sign and upload:**

   ```sh
   bash scripts/release/sign.sh "$TAG" --apply
   ```

   Touch the key once per bundle again. You should see `Uploaded apelora-bundle-<tag>-x86_64.sig` and `Uploaded apelora-bundle-<tag>-aarch64.sig`.
5. **Check the release as an administrator would:**

   ```sh
   D=$(mktemp -d) && cd "$D"
   gh release download "$TAG" --repo Apelora/apelora-fabric --pattern "apelora-bundle-$TAG-x86_64.*"
   sed -n '/apelora-release-signers:start/,/apelora-release-signers:end/p' "$REPO_DIR/SECURITY.md" | grep -vE '^(<!--|```)' > allowed_signers
   bash "$REPO_DIR/scripts/release/verify.sh" "apelora-bundle-$TAG-x86_64.tar.gz" allowed_signers
   ```

   You should see `VERIFIED: … signed by apelora-release-1 (apelora-release)`.

Running `sign.sh` again on a signed release changes nothing: it says `already signed` for each bundle.

## 4. Replace or withdraw a key

**Planned replacement,** for example when a security key is retired:

1. Make a new key on a new security key, as in section 1, with the next number in its name (`apelora-release-3`).
2. Add its line to both published blocks (section 2), next to the existing lines. Release that change. Administrators must have the new line before any bundle is signed with it, so allow at least one release for them to update their `allowed_signers` file.
3. Sign the next release with the new key.
4. Remove the retired key's line from both blocks, and say so in the next release's notes. Bundles that were signed with the retired key then no longer verify for administrators who update their file. Re-sign the releases that are still in use with `sign.sh "$TAG" --apply --replace` before you remove the line.

**A security key is lost or may be compromised:**

1. **Remove its line** from both published blocks at once, push to `main`, and update the website.
2. **Sign with the backup key** from now on (`APELORA_RELEASE_SIGNING_KEY=~/.ssh/apelora-release/release-2`), and make a new backup key (section 1).
3. **Re-sign the releases still in use** with the remaining key: `sign.sh "$TAG" --apply --replace` for each.
4. **Tell administrators.** Publish a security advisory (see `SECURITY.md`) and add a note to the next release: remove the withdrawn line from `allowed_signers`, and download the signatures of the releases you re-signed again.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `sign: set APELORA_RELEASE_SIGNING_KEY to your signing key …` | The variable is not set | Set it to the key-handle file (section 3, step 1). |
| `sign: the signing key is inside the repository; keep it outside` | The key file is under the checkout | Move the key files out of the repository. Never commit them. |
| `sign: SECURITY.md still holds the placeholder, not the project's release key …` | The keys are not published yet | Publish them first (section 2). |
| `sign: … does not match its checksum in SHA256SUMS-services-<arch>; nothing signed` | The download changed, or the release's files were replaced | Do not sign. Download again. If it fails again, compare the release's assets with the workflow run, and treat the release as broken (RELEASING.md, If a release goes wrong). |
| `sign: the attestation of … did not verify; nothing signed` | The bundle was not built by `release.yml` at this tag on GitHub's runners, or `gh` is older than 2.49 | Check `gh --version`. Otherwise do not sign: the bundle is not the one the workflow built. |
| `sign: the signed bundle did not verify against … (is this key one of the published keys?); nothing uploaded` | You signed with a key that is not in `SECURITY.md`, or the bundle's own files do not match its checksum list | Use a published key. If the key is right, the message above it from `verify.sh` names the file that failed: do not sign that bundle. |
| `sign: release … has no apelora-bundle-<tag>-<arch>.tar.gz …` | The release predates bundles (`v0.1.0-alpha.12` and earlier), or the workflow failed | Nothing to sign. For a new release, check the workflow run. |
| `ssh-keygen` says `device not found`, or reports an error about the security key provider | The security key is not inserted, or this `ssh-keygen` cannot talk to security keys (the one macOS ships) | Insert the key. On macOS, use Homebrew's OpenSSH. |
| `ssh-keygen` asks for the PIN and fails | Wrong PIN | Try again, carefully: a security key locks itself after a number of wrong PINs. The backup key is the way back then. |

## Details

| Item | Value |
|---|---|
| What is signed | The bundle's `SHA256SUMS`, which lists every file in the bundle with its SHA-256 checksum. `verify.sh` checks the signature first, then every file against the list, then that nothing else is in the bundle |
| Signature format | OpenSSH signature (`ssh-keygen -Y sign`), namespace `apelora-release` |
| Where it is published | `apelora-bundle-<tag>-<arch>.sig` on the release, next to the bundle |
| Who builds the bundle | `.github/workflows/release.yml`, job **Services and upgrade bundle**, with `scripts/release/bundle.sh --unsigned --prebuilt`; its checksum is in `SHA256SUMS-services-<arch>` |
| What `sign.sh` checks before signing | The checksum, and `gh attestation verify --repo Apelora/apelora-fabric --signer-workflow Apelora/apelora-fabric/.github/workflows/release.yml --source-ref refs/tags/<tag> --deny-self-hosted-runners` |
| `sign.sh` settings | `APELORA_RELEASE_SIGNING_KEY` (required), `APELORA_RELEASE_SIGNERS` (an `allowed_signers` file to check against instead of `SECURITY.md`, to try a key before it is published), `APELORA_RELEASE_REPO` (default `Apelora/apelora-fabric`) |
| `sign.sh` options | `--apply` uploads; `--replace` signs and uploads again over an existing signature |

**A new workstation.** The key handle is stored on the security key (`-O resident`). To get the handle file back, insert the key and run `cd ~/.ssh/apelora-release && ssh-keygen -K`. It writes a key-handle file whose name begins `id_ed25519_sk_rk`, and its `.pub`; rename them to `release-1` and `release-1.pub`.

**Why a person signs, not CI.** A key in CI could be used by anyone who can change the workflow, or by a compromised action in the job. The trade-off is a manual step after each release: a pre-release's bundles have no signature until a maintainer runs `sign.sh`.

## Before you rely on it

- `sign.sh`, `verify.sh` and `upgrade.sh` are tested together with a throwaway ordinary Ed25519 key and a stand-in for `gh` (`scripts/release/test-sign.sh`): signing, the refusal of a changed bundle, of a bundle without a signature, of a key that is not allowed, of a download that does not match its checksum and of a failed attestation.
- No hardware security key has signed a bundle yet, and no release has had its bundles signed.
- The release workflow's bundle step has not run on a tag yet. The first release after this change is the first to carry bundles.

## Further reading

- [ADR 0010](../adr/0010-disconnected-installations.md): installations without internet access, and how published bundles are signed.
- [Releasing](RELEASING.md): the whole release procedure.
- [Update without internet access](../runbooks/offline-update.md): what administrators do with a signed bundle.
- OpenSSH's `ssh-keygen(1)` manual: the `-Y sign`, `-Y verify` and `-K` options, and security keys.
