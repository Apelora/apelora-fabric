# Running Apelora without internet access

This page explains what an installation with no internet access needs, what Apelora does for it, and what the operator provides inside the site. Such a site is called *disconnected*, or *air-gapped* when nothing at all crosses its boundary except approved media. The page is written for administrators who plan or run such a site. The decision behind it is [ADR 0010](../adr/0010-disconnected-installations.md). Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- Apelora never calls home, sends telemetry or checks a licence online, so it needs nothing outside the site.
- Everything Apelora depends on runs inside the site: package and image mirrors, PostgreSQL, time, names, certificates and the metrics collector.
- Module images come only from the site's own mirrors when `APELORA_IMAGE_SERVERS=mirrors-only` is set, and their pinned fingerprints and digests still apply.
- Apelora itself arrives as a signed release bundle, carried in on approved media and checked offline before it is installed.

## 1. What runs inside the site

```mermaid
flowchart LR
  subgraph OUT["Connected system, outside"]
    BUILD["Release bundle<br/>built and signed"]
    COPY["Images and packages<br/>copied from upstream"]
  end
  MEDIA["Approved media"]
  subgraph SITE["Disconnected site"]
    APE["Apelora<br/>control plane and worker"]
    INC["Incus and OVN<br/>on every server"]
    PKG["Package mirror"]
    IMG["Image mirror<br/>simplestreams server and OCI registry"]
    PG["PostgreSQL"]
    SVC["NTP, DNS and<br/>an internal certificate authority"]
    MON["Metrics collector<br/>with its storage and alerting"]
  end
  BUILD --> MEDIA
  COPY --> MEDIA
  MEDIA --> PKG
  MEDIA --> IMG
  MEDIA --> APE
  PKG --> INC
  IMG --> INC
  APE --> INC
  APE --> PG
  MON --> APE
  MON --> INC
```

Data crosses the boundary in one direction only: in, on approved media. Nothing inside the site sends anything out.

| Apelora needs | Inside a disconnected site | Who provides it |
|---|---|---|
| Incus on every server | Incus packages from your package mirror | you |
| OVN, for application networks | OVN packages from your package mirror | you |
| PostgreSQL | a PostgreSQL inside the site | you |
| Module images: system containers, VMs, OCI images | an image mirror holding the images your module classes pin: a simplestreams server and an OCI registry. Set `APELORA_IMAGE_MIRRORS` and `APELORA_IMAGE_SERVERS=mirrors-only` (§3). | you run the mirror. Apelora applies the mirrors in both services. |
| Sign-in | local accounts, a directory inside the site ([ADR 0007](../adr/0007-sign-in-methods.md)), or an internal identity provider | Apelora supports all three |
| Time | NTP servers inside the site | you |
| Names | DNS inside the site | you |
| Certificates | an internal certificate authority for the API, Incus and OVN | you. The Console shows when certificates expire. |
| Apelora itself | the release bundle, carried in on approved media and checked offline (§4) | Apelora's release scripts |
| Updates | the next release bundle, verified and then installed. `apelora-control-plane migrate` upgrades the tables before the services start. | the [offline-update runbook](../runbooks/offline-update.md) |
| Monitoring | a metrics collector, its storage and its alerting, inside the site. It scrapes Apelora's `/metrics`, every Incus server's `/1.0/metrics` with a metrics-only certificate, PostgreSQL and the members ([monitoring](MONITORING.md)). | Apelora serves its endpoints. You run the collector. |

## 2. What Apelora never does

- It never calls home, sends telemetry or checks a licence online. Metrics are answered only when the collector inside the site asks. Nothing is pushed.
- Its browser apps never load fonts, scripts or styles from outside their own origin.
- It never installs packages on servers.
- With `APELORA_IMAGE_SERVERS=mirrors-only`, it never pulls an image from a server that is not one of the installation's mirrors.

## 3. Setting up image mirrors

1. List the images your module classes pin. The Studio's catalog shows each class's image server, alias, and fingerprint or digest.
2. On a connected system, copy those images into your mirror. Carry them in and import them:
   - simplestreams images go to an image server inside the site;
   - OCI images go to a registry inside the site.
3. Configure both services, the control plane and the worker:

   ```sh
   APELORA_IMAGE_MIRRORS="https://images.upstream.example=https://images.mirror.internal,https://registry.upstream.example=https://registry.mirror.internal"
   APELORA_IMAGE_SERVERS=mirrors-only
   ```

   At start, each service logs `images come from this installation's mirrors`, with the number of mirrors and the mode.
4. Check the result in the Fabric Console under **Preflight** and **Administration → Image mirrors**. Both read `GET /api/v1/image-mirrors`, which needs `cluster.view`. They show:
   - the mode, with a warning when mirrors are set but other servers are still allowed, or when none are set. No mirrors is fine for a site with internet access;
   - each upstream → mirror pair, whether the mirror answers, and when it was checked;
   - each image server that the catalog's deployable classes use, the classes and settings that need it, and whether it is mirrored, pulled directly or refused.

   How a mirror is checked: an HTTPS GET of `/streams/v1/index.json` for simplestreams, or of `/v2/` for an OCI registry, where 200 and 401 both count as answering. The timeout is 3 s and redirects are not followed. Certificates are checked against the system's trust store, so install your internal certificate authority there. Each mirror is probed at most once a minute, however often the page or Preflight is opened. Upstream servers are never contacted.

   The view shows what the control plane read at start. The worker reads its own environment, so set both the same.
5. Deploy a module. If its image server has no mirror, the deployment fails with *image server … is not one of this installation's mirrors (only mirrors may be used)*. Add the mirror and retry.

Pins still hold. Incus refuses a mirror that serves a different image than the pinned fingerprint or digest.

## 4. Releases and updates

The release bundle is one archive that holds everything needed to install or update Apelora. It is built on a connected system and checked offline.

- **Building it.** `scripts/release/bundle.sh` builds `dist/apelora-<version>.tar.gz` for the architecture of the machine it runs on. The bundle holds:
  - the control plane, the worker and the service-name resolver (`apelora-dns`);
  - the two web apps, the Studio and the Fabric Console;
  - the database migrations, the documentation and the licence notices;
  - a software inventory (`inventory/cargo.json`, `inventory/npm.json`) and `BUILD-INFO`;
  - `SHA256SUMS`, and `SHA256SUMS.sig`: an OpenSSH signature (`ssh-keygen -Y sign`, namespace `apelora-release`) made with the key in `APELORA_RELEASE_SIGNING_KEY`.
- **The signing key.** The script refuses to sign without a key, and refuses a key inside the repository. It never creates one. `--unsigned` builds a bundle without a signature, which `verify.sh` refuses until a detached signature is next to it (`scripts/release/sign.sh` makes one for a published release). The script creates no tag and publishes nothing.
- **Checking it.** `scripts/release/verify.sh <bundle> <allowed_signers> [<signature>]` checks the signature against the release keys you trust, then every checksum, then that the bundle holds nothing unlisted. From an archive it unpacks only `SHA256SUMS` before the signature is checked. It needs only OpenSSH, `tar`, and `sha256sum` or `shasum`.
- **Installing and updating.** Follow [offline-update.md](../runbooks/offline-update.md).

Releases after `v0.1.0-alpha.12` attach one bundle per architecture, `apelora-bundle-<tag>-<arch>.tar.gz`, next to each service and web app as its own archive and one archive of install files (units, web server files, backup and upgrade scripts), all with checksums and attestations. The release workflow builds the bundle unsigned. A maintainer signs it offline, with a hardware-backed key that never goes to CI, and attaches `apelora-bundle-<tag>-<arch>.sig` ([ADR 0010](../adr/0010-disconnected-installations.md), [release signing](../development/RELEASE-SIGNING.md)). `verify.sh` and `upgrade.sh` take the archive with that signature next to it. Until a release's bundle is signed, or for releases up to `v0.1.0-alpha.12`, carry the release archives in and upgrade by hand ([offline-update.md](../runbooks/offline-update.md) says how). An organisation can still build and sign its own bundle with `bundle.sh` and its own key.

## Status

- The mirror rules and the mirror checks have been tested with unit and API tests, and against local test servers. The Console page has been tested in a browser against a stubbed API. Nothing has run against a real mirror yet.
- The bundle has been built, signed and verified locally. Tampering was refused. Signing a release's bundle with `sign.sh` and installing it from the archive and its `.sig` are tested with a stand-in bundle (`scripts/release/test-sign.sh`). No published release has a bundle yet: the first release after `v0.1.0-alpha.12` is the first to carry one.
- Still to do:
  - run the real-Incus tests in the lab with outbound traffic blocked and a mirror inside. The blocked-egress profile is built (`scripts/test-cluster/egress.sh`, [TEST-CLUSTER.md](../development/TEST-CLUSTER.md)) and its rules are checked, but it has not been run;
  - carry out the offline update on an installation, and record the result in the runbook. Stopping the services, migrating and restoring PostgreSQL during an update have not been tried on an installation.

Details are in [current state](current-state.md).
