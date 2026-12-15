<p align="center">
  <img src="assets/brand/logo.svg" alt="Apelora Fabric logo" width="96" height="96">
</p>

<h1 align="center">Apelora Fabric</h1>

<p align="center">
  <strong>Draw a distributed application, then run it on your own Linux servers.</strong>
</p>

<p align="center">
  <a href="https://github.com/Apelora/apelora-fabric/actions/workflows/ci.yml"><img src="https://github.com/Apelora/apelora-fabric/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/Apelora/apelora-fabric/actions/workflows/github-code-scanning/codeql"><img src="https://github.com/Apelora/apelora-fabric/actions/workflows/github-code-scanning/codeql/badge.svg" alt="CodeQL"></a>
  <a href="https://github.com/Apelora/apelora-fabric/actions/workflows/upstream-check.yml"><img src="https://github.com/Apelora/apelora-fabric/actions/workflows/upstream-check.yml/badge.svg" alt="Upstream check"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--only-blue" alt="License: AGPL-3.0-only"></a>
  <a href="https://github.com/Apelora/apelora-fabric/releases"><img src="https://img.shields.io/github/v/release/Apelora/apelora-fabric?include_prereleases&sort=semver&label=release" alt="Newest release"></a>
  <a href="upstream.lock.yaml"><img src="https://img.shields.io/badge/dynamic/yaml?url=https%3A%2F%2Fraw.githubusercontent.com%2FApelora%2Fapelora-fabric%2Fmain%2Fupstream.lock.yaml&query=%24.upstreams.incus.tested_release&label=Incus&color=orange" alt="Incus release Apelora is tested with"></a>
  <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/Rust-1.88%2B-informational" alt="Rust 1.88 or later"></a>
  <a href="docs/architecture/current-state.md"><img src="https://img.shields.io/badge/status-early%20development-lightgrey" alt="Status: early development"></a>
  <a href="#citing-apelora-fabric"><img src="https://img.shields.io/badge/cite-CITATION.cff-9cf" alt="Cite this project"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> &nbsp;|&nbsp;
  <a href="docs/architecture/current-state.md">What works today</a> &nbsp;|&nbsp;
  <a href="#documentation">Documentation</a> &nbsp;|&nbsp;
  <a href="#citing-apelora-fabric">Cite</a>
</p>

<p align="center">
  <img src="docs/screenshots/15-networked-stack-link-tags-1440x900.png" alt="Apelora Studio: a gateway, a load balancer, two web servers, a PostgreSQL database and Grafana connected on the canvas" width="900">
</p>

For teams that run their own servers and would rather connect parts than hand-write container, network and firewall configuration. You connect modules such as a gateway, NGINX and PostgreSQL in a visual designer. Apelora turns each connection into an access rule and a service address on the application's private network. It keeps the replicas you asked for running on [Incus](https://linuxcontainers.org/incus/).

> **Status: early development.** Core paths are tested on a disposable four-member Incus cluster, Lima VMs standing in for physical servers. It is not ready for production. See [what works today](docs/architecture/current-state.md) and the [known limitations](docs/architecture/current-state.md#known-limitations).

## How it works

Three steps, from drawing to running application:

1. **Design.** In Apelora Studio, drag modules onto the canvas and connect their typed ports. The designer refuses connections that cannot work, such as HTTP into a database port.
2. **Deploy.** The control plane checks the design against the cluster. The deployment worker then creates each module's instances in Incus (a system container, OCI container or VM, as its class says; one per replica) as durable jobs, so a crash or a repeated request never creates duplicates.
3. **Operate.** Only the connections you drew are allowed through. Replicas are spread across servers, unhealthy ones are restarted, and lost ones are replaced when a server fails.

<p align="center">
  <img src="docs/assets/diagrams/design-to-cluster.svg" alt="A Studio design with a gateway, a web module with three replicas and a database with a volume. On three Incus servers the web replicas run apart on the application's OVN network behind a service address the gateway publishes; the database stays in the design until PostgreSQL has a runtime" width="900">
</p>

<p align="center">
  <img src="docs/assets/diagrams/platform-layers.svg" alt="Apelora's layers: people, Studio and Fabric Console, the control plane, the Incus cluster with OCI containers, system containers and VMs, the local, backup and shared storage pools, OVN, and the physical servers" width="900">
</p>

Apelora owns the application: its design, desired state, connections, replicas and health. Incus owns the servers: membership, placement and the instances themselves. Apelora talks to Incus only through its documented REST API.

### Networking and storage

<p align="center">
  <img src="docs/assets/diagrams/network-options.svg" alt="Networking: one OVN network per application with access rules, address sets, service discovery and internet access; the network types Incus offers (OVN, bridge, macvlan, SR-IOV, physical); management, tunnel and uplink links on each server" width="900">
</p>

<p align="center">
  <img src="docs/assets/diagrams/storage-options.svg" alt="Storage: local disks used today; clustered LVM on a SAN running in the lab, not used by Apelora yet; distributed storage planned; both would let instances restart on another server after a failure; NAS shares over NFS or SMB/CIFS for backups and files a module mounts" width="900">
</p>

## What is in this repository

| Part | Location | State |
|---|---|---|
| **Apelora Studio**: visual application designer (React, React Flow) | [`apps/studio`](apps/studio) | Working; deploys through the control plane |
| **Fabric Console**: cluster administration (servers, instances, enrolment, audit) | [`apps/fabric-console`](apps/fabric-console) | Working |
| **Control plane**: Rust (Axum) API, plans, deployments, roles, audit | [`services/control-plane`](services/control-plane) | Working; tested on Incus |
| **Deployment worker**: jobs, network enforcement, replica supervision, recovery | [`services/deployment-worker`](services/deployment-worker) | Working; tested on Incus |
| **Incus adapter** and shared Rust domain | [`crates/`](crates) | Working |
| **Catalog and model**: module definitions, ports, schema | [`packages/`](packages) | Working |

Results are labelled by how they were checked: **REAL INCUS TESTED** (on the disposable cluster), **CONTRACT VERIFIED** (against recorded Incus responses) or **MOCK VERIFIED** (against the mock provider).

## Quick start

Try the designer in your browser first, then deploy to a small Incus cluster that runs in virtual machines on your workstation. You need Node.js 22 or later; the second part also needs Docker, the Rust toolchain and an Apple Silicon Mac with [Lima](https://lima-vm.io).

### 1. Try the designer

```sh
npm install
npm run dev          # Studio at http://127.0.0.1:5173
```

Open <http://127.0.0.1:5173>. On its own, the Studio uses sample data and deploys nothing.

### 2. Deploy to a cluster on your workstation

Start PostgreSQL, a disposable Incus cluster (Lima virtual machines standing in for physical servers), the control plane and the Fabric Console:

```sh
docker compose -f infra/dev/compose.yaml up -d       # PostgreSQL on 127.0.0.1:15432
bash scripts/test-cluster/up.sh                      # disposable Incus cluster
source ~/.config/apelora/test-cluster/env            # its address and client certificate
cargo run -p apelora-control-plane                   # API at http://127.0.0.1:8080
npm run dev:console                                  # Fabric Console at http://127.0.0.1:5174
```

### 3. Sign in

Create an administrator token in another terminal. It is shown only once:

```sh
cargo run -p apelora-control-plane -- token create --name me --role fabric-admin
```

Open the Fabric Console at <http://127.0.0.1:5174> and paste the token. The Servers page lists the cluster's members.

### Next

- [Testing without hardware](docs/guides/testing-without-hardware.md): what you can try on one workstation, and what needs real servers.
- [Test cluster walkthrough](docs/development/TEST-CLUSTER.md): more members, OVN networking, shared storage.
- [Signing in](docs/guides/signing-in.md): development mode, API tokens, your organisation's identity provider.
- On your own servers: [servers and network](docs/guides/servers-and-network.md), then [install Incus and form the cluster](docs/guides/install-incus.md) (five short pages: packages, cluster, storage, OVN, project and identities), then [install Apelora Fabric](docs/guides/installing-apelora.md).

### Checks

```sh
npm run typecheck && npm run lint && npm test && npm run build
npx playwright install chromium && npm run test:e2e
cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

## Documentation

| Read this | For |
|---|---|
| [Current state](docs/architecture/current-state.md) | What is verified, how, and the known limitations |
| [Platform architecture](docs/architecture/PLATFORM-ARCHITECTURE.md) | The target design and who owns which state |
| [Decisions](docs/adr/) | Architecture decision records |
| [Connections and scale](docs/architecture/CONNECTIONS-AND-SCALE.md) | Every connection between the layers, and how far each layer scales |
| [One design at every size](docs/architecture/EVERY-SIZE.md) | Communication, audit, security, roles, failure detection, HA and backups from three servers to the global fabric |
| [Global fabric](docs/architecture/GLOBAL-FABRIC.md) and [cloud roadmap](docs/architecture/CLOUD-ROADMAP.md) | Regions, sites and sectors; the capabilities still to build |
| [Disconnected installations](docs/architecture/DISCONNECTED.md) | Running without internet access |
| [Console plan](docs/development/CONSOLE-PLAN.md) | What the Fabric Console still needs, in waves |
| [Implementation phases](docs/development/IMPLEMENTATION-PHASES.md) | The build plan, phase by phase |
| [Testing without hardware](docs/guides/testing-without-hardware.md) | Running and testing everything on one Mac: the mock, the Lima lab, what happens to IPMI/BMC, PXE and the physical network, and what only real servers can prove |
| [Signing in](docs/guides/signing-in.md) | Signing in to the Fabric Console and the Studio; setting up an identity provider; troubleshooting |
| [Runbooks](docs/runbooks/README.md) | Operating procedures: member failure, quorum loss, certificates |
| [Studio design](docs/architecture/STUDIO-MVP.md) | How the designer works; screenshots in [`docs/screenshots/`](docs/screenshots/) |
| [AGENTS.md](AGENTS.md) | Project rules for contributors and coding agents |

## Citing Apelora Fabric

If you use Apelora Fabric in research or a publication, please cite it. GitHub's **Cite this repository** button (in the sidebar) reads [`CITATION.cff`](CITATION.cff) and gives APA and BibTeX. In BibTeX:

```bibtex
@software{suliman_apelora_fabric,
  author  = {Suliman, Tamir},
  title   = {Apelora Fabric: designing and operating distributed applications on Incus},
  url     = {https://github.com/Apelora/apelora-fabric},
  license = {AGPL-3.0-only},
  year    = {2026}
}
```

## Licensing

**Community:** GNU Affero General Public License version 3 only (`AGPL-3.0-only`). See [LICENSE](LICENSE) and the [official license](https://www.gnu.org/licenses/agpl-3.0.html).

**Commercial:** A separate negotiated license may be available from the copyright owners. See [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md). Commercial use is also permitted under AGPLv3 when its conditions are met; a commercial license is *not* mandatory merely because the user is a business.

**Marks:** Code licensing does not grant a right to use Apelora names or logos to imply official endorsement. See [TRADEMARKS.md](TRADEMARKS.md).

**Note:** [`LICENSE`](LICENSE) holds the complete, unmodified GNU AGPLv3 text (installed 2026-10-21 with `scripts/install-agpl-license.sh`, which fetches it from the GNU project and checks it). Upstream licences (Incus is Apache-2.0) and the contributor rights needed to support dual licensing still need review before a release.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). The initial contribution policy limits outside code contributions while commercial licensing rights are being designed.
