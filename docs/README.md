# Apelora documentation

Where to start, by what you want to do. The same pages are published, with the API reference, at <https://apelora.github.io/docs/>.

## I design and deploy applications

1. [Your first application](guides/first-application.md): from an empty canvas to a running NGINX, in ten steps.
2. [Designing in the Studio](guides/studio.md): modules, ports, cables, settings, volumes and validation.
3. [Deploying and updating applications](guides/deploying-applications.md): versions, the plan, updates, Start, Stop and Migrate.
4. [Terminal sessions](guides/terminal-sessions.md): a shell inside a running module.
5. [Module catalog](architecture/CATALOG.md): every module, and which ones deploy.

## I install and run the cluster

1. [Servers and network](guides/servers-and-network.md), then [install Incus](guides/install-incus.md) and [install Apelora](guides/installing-apelora.md). On mini PCs, start with [build a cluster on small desktop computers](guides/small-desktop-cluster.md).
2. [Signing in](guides/signing-in.md): the first token, roles, identity providers, local accounts and directories.
3. [Access, roles and tokens](guides/access-and-tokens.md): giving and taking access, approvals, policies and quotas.
4. [A tour of the Fabric Console](guides/fabric-console.md): every page, what it is for, and who sees it.
5. [Certificates and names](guides/certificates-and-names.md): HTTPS, trusting your own certificate authority, and service names.
6. [Another Incus cluster as a sector](guides/sectors.md): deploying into a second cluster from the same installation.
7. [Backups and upgrades](guides/looking-after-apelora.md): Apelora's database, new Apelora releases and new Incus releases.
8. [Harden an installation](guides/hardening-apelora.md): every setting and step that hardens an installation, each with a check, and what Apelora cannot protect yet.
9. [Run several control planes](guides/several-control-planes.md): a second host, so that the API and the screens survive the loss of one.
10. [A standby for Apelora's database](guides/database-standby.md): a second PostgreSQL server that takes over when the first is lost.
11. [Availability and recovery](architecture/AVAILABILITY-AND-RECOVERY.md): what keeps working when each part fails, what Apelora does by itself, what you must do, and the measured recovery times.
12. [Runbooks](runbooks/README.md): what to do when something fails, step by step.
12. [Settings reference](architecture/SETTINGS.md): every environment variable.

## I automate through the API

1. [Automating with the API](guides/api.md): tokens, paging, retries, waiting for work, a complete deployment in curl and TypeScript, and recipes.
2. The API reference: `packages/api-client/openapi.json`, or `GET /api/v1/openapi.json` on a running control plane. The website shows every operation with an example.

## Everyone

- [Glossary](guides/glossary.md): the words Apelora uses.
- [What works today](architecture/current-state.md): what is built, how it was tested, and the known limits.
- [Testing without hardware](guides/testing-without-hardware.md): the whole stack on one workstation.
- How it is put together: [platform architecture](architecture/PLATFORM-ARCHITECTURE.md), [identity and authorization](architecture/IDENTITY-AND-AUTHORIZATION.md), [storage](architecture/STORAGE.md). Decisions are in [adr/](adr/), feature designs in [design/](design/).
- Working on Apelora itself: [lessons learned](development/LESSONS-LEARNED.md), [the test cluster](development/TEST-CLUSTER.md), [CI](development/CI.md).
