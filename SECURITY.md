# Security policy

Apelora Fabric is in alpha (`v0.1.0-alpha.N` pre-releases) and has not been independently audited. Do not run it on production servers until the control plane, the deployment worker, network isolation, authentication and the privilege boundaries have had an independent security review. What is built, and how each part was verified, is in [current state](docs/architecture/current-state.md).

## Reporting a vulnerability

**Do not open a public issue** for security problems, and do not post exploit details or secrets publicly.

Report privately using GitHub's **private vulnerability reporting**: open the repository's **Security** tab and choose **Report a vulnerability** (https://github.com/Apelora/apelora-fabric/security/advisories/new).

Please include the affected component (Studio, Fabric Console, control plane, deployment worker, Incus adapter, module catalog, release or install scripts), the version (`apelora-control-plane --version`) or commit, reproduction steps, and the impact you observe.

## What to expect

- Acknowledgement within 5 business days
- An initial assessment and next steps within 14 days
- Coordinated disclosure: we will agree on a fix and disclosure timeline with you and credit you if you wish

## Scope

In scope: all code in this repository, including the control plane API, the deployment worker, the Incus adapter, the Studio and Fabric Console, and the catalog/assembly formats. Out of scope: vulnerabilities in Incus, LXC or QEMU themselves (report those to their upstream security teams), in third-party module images, or in upstream dependencies (report upstream; tell us too if we are affected).

## Release signing keys

Each release has an upgrade bundle per architecture, `apelora-bundle-<tag>-<arch>.tar.gz`. A maintainer signs it after the release is published, on their own machine, with a key held on a hardware security key. The signature is attached to the release as `apelora-bundle-<tag>-<arch>.sig`. The signing key is never stored in CI or on a server.

To check a bundle, put the lines below in an `allowed_signers` file, for example `/etc/apelora/allowed_signers`, and run `scripts/release/verify.sh <bundle> <allowed_signers>`. `scripts/ops/upgrade.sh` runs the same check. Take these lines from this file, and compare them with the copy in the install guide (Upgrading Apelora) on the website. Do not take them from the same place as the bundle.

**No key is published yet.** The lines below are placeholders. `verify.sh` refuses a file that holds them, and every bundle stays unsigned until the keys are published here (the maintainers' procedure is in `docs/development/RELEASE-SIGNING.md`).

<!-- apelora-release-signers:start -->
```text
apelora-release-1 namespaces="apelora-release" sk-ssh-ed25519@openssh.com PLACEHOLDER-NOT-A-KEY-primary-release-key-not-published-yet
apelora-release-2 namespaces="apelora-release" sk-ssh-ed25519@openssh.com PLACEHOLDER-NOT-A-KEY-backup-release-key-not-published-yet
```
<!-- apelora-release-signers:end -->

The first line is the key in daily use. The second is its backup, on a second hardware key kept apart from the first. A key that is withdrawn is removed from this list and the change is announced in the next release's notes.

## Supported versions

There are no stable releases yet. A security fix goes to `main` and into the next pre-release; earlier pre-releases get none. Only the newest one is supported, so keep an installation current ([upgrade Apelora](docs/runbooks/upgrade-apelora.md)).
