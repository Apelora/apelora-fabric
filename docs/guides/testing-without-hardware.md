# Testing without buying hardware

This page is for people who want to build, run and test Apelora before they have servers. It shows two levels, both on one Mac or Linux workstation. Level 1 runs all of Apelora on a simulated cluster. Level 2 runs real Incus in virtual machines on an Apple Silicon Mac. The last sections say what only real servers can show.

## Before you start

- A copy of the repository, with `npm install` run in it.
- [Node.js](https://nodejs.org) 22 or newer, [Docker](https://docs.docker.com/get-started/get-docker/) and [rustup](https://rustup.rs).
- For level 2: an Apple Silicon Mac and [Lima](https://lima-vm.io). See [What level 2 needs](#what-level-2-needs).

Run every command from the repository's folder.

## Level 1: a simulated cluster

Everything runs: the database, the control plane, a deployment worker, the Fabric Console and the Studio. Incus is simulated by the *mock provider*, so nothing really runs on a server. You can sign in, design, publish, deploy, and Start and Stop applications. Use four terminal windows.

1. **Start the development database.** In the first window:

   ```sh
   docker compose -f infra/dev/compose.yaml up -d
   ```

   You should see the container `apelora-dev-db` start. It listens on `127.0.0.1:15432`, on your computer only.

2. **Start the control plane, with a worker inside it.** In the first window:

   ```sh
   APELORA_MOCK_WORKER=1 cargo run -p apelora-control-plane --features dev-worker
   ```

   The first build takes several minutes. Inside the repository, `cargo` finds the development database by itself. You should see the warning `a deployment worker runs inside the control plane on the mock cluster (development only)`, then `control plane listening` with the address `127.0.0.1:8080`.

3. **Create a token to sign in with.** In the second window:

   ```sh
   cargo run -p apelora-control-plane --features dev-worker -- token create --name me --role fabric-admin
   ```

   You should see `Created token`, and the token on the next line. It starts with `apl_` and is shown only once: copy it now.

4. **Start the Fabric Console.** In the third window:

   ```sh
   npm run dev:console
   ```

5. **Start the Studio.** In the fourth window:

   ```sh
   npm run dev
   ```

6. **Sign in to the Console.** Open `http://127.0.0.1:5174`. If the page asks for a username and password, choose **Use an API token instead**. Paste the token and choose **Sign in**. You should see the **Overview**, with the badge **Mock · not a real cluster** next to the product name.

7. **Open the Studio.** Open `http://127.0.0.1:5173` and connect it to the control plane with the same token. A deployment you start there is carried out by the worker, and its instances appear on the simulated cluster. Every page that shows simulated data says "Mock".

To stop, press **Ctrl+C** in each window, then run `docker compose -f infra/dev/compose.yaml down`. Your applications and tokens are kept. Add `-v` to that command to delete them too.

To try a cluster that mixes architectures, start the control plane in step 2 with `APELORA_MOCK_ARCHITECTURES=x86_64,aarch64` in front of the command. The second simulated server is then `aarch64`, and the others stay `x86_64`. The first is the server Apelora connects to. The Studio's capacity panel then shows both architectures.

This level checks the screens, the permissions and the deployment logic. It tells you nothing about how Incus, storage or the network behave.

## Level 2: real Incus in virtual machines on a Mac

Each Lima virtual machine (VM) plays one server. The lab starts with one member. Scripts add the rest, up to four members plus a fifth VM that plays a storage area network (SAN). The [test cluster walkthrough](../development/TEST-CLUSTER.md) shows each script.

1. **Install Lima**, once:

   ```sh
   brew install lima
   ```

2. **Create the first Incus member.** It is safe to run again:

   ```sh
   bash scripts/test-cluster/up.sh
   ```

3. **Load its address and client certificates** into the shell:

   ```sh
   source ~/.config/apelora/test-cluster/env
   ```

4. **Start the development database**, as in level 1, step 1.

5. **Start the control plane.** In the same shell:

   ```sh
   cargo run -p apelora-control-plane
   ```

   You should see `control plane listening`. It now talks to the lab.

6. **Start the worker** in a second shell, after step 3 there too. Give it only the deploy identity:

   ```sh
   env -u APELORA_INCUS_ADMIN_CLIENT_CERT -u APELORA_INCUS_ADMIN_CLIENT_KEY cargo run -p apelora-deployment-worker
   ```

7. **Sign in**, as in level 1, steps 3 to 7. The Console's badge now says **Connected**.

To grow the lab, run `add-member.sh`, `ovn.sh`, `shared-storage.sh`, `backup-pool.sh` and `placement.sh` from `scripts/test-cluster/`, as the walkthrough says.

### What level 2 needs

| Resource | Needed |
|---|---|
| Machine | Apple Silicon. Virtual machines inside the lab (QEMU) need an M3 or later with macOS 15. Containers do not |
| Memory | 8 GiB per member VM, 2 GiB for the SAN VM, 6 GiB for the optional MAAS VM. Start with one or two members. The full lab needs about 40 GiB |
| Disk | 40 GiB per VM, allocated as it is used |
| Safety | Only the lab VMs are ever changed: `apelora-incus`, `apelora-incus-2`, `-3`, `-4` and `apelora-san`. Credentials live in `~/.config/apelora/test-cluster`, never in the repository |

## What the lab covers, and what it cannot

| Concern | On your Mac | What Apelora does |
|---|---|---|
| Power and BMC (IPMI, Redfish) | There is no baseboard management controller (BMC). A VM's power button is `limactl stop` | Before Apelora restarts a failed server's modules elsewhere, it *fences* the server: it makes sure it is off. Three things count. Incus reports the server offline **and** its storage lease is dead. Or a person confirms it is off. Or Apelora switches it off through its BMC ([ADR 0014](../adr/0014-bmc-power-off-fencing.md)). In the lab, a provider that force-stops the VM plays the BMC: `HA_DRILL_BMC=1 bash scripts/test-cluster/ha-drill.sh plan` prints the steps. A BMC makes fencing possible in more cases. On clustered LVM, it does not make the restart faster ([member failure](../runbooks/member-failure.md)). BMC credentials never go in the database, the logs, the browser or the repository |
| Provisioning (PXE, installing an operating system) | Not needed: VMs boot from a cloud image | A machine that is already installed joins with a one-time token ([enrolling a server](../design/node-enrolment.md)). MAAS can find a machine, commission it, install an operating system, run hardware tests, release it and power it off ([installing a server with MAAS](../design/provisioner-maas.md)). The lab's optional MAAS VM holds machine records with manual power. They do not boot |
| Module network | Real. OVN runs across the VMs, with one network per application and deny-by-default rules compiled from the connections drawn in the Studio | Apelora compiles connections into OVN networks and access rules through the Incus API. The Networks page shows the intended rules next to Incus's |
| Physical network (switches, VLANs, bonds, uplinks) | Not covered. The VMs share a NAT bridge | Stays with the operator. Preflight checks the uplink ranges Apelora needs |
| Shared storage | Real. An iSCSI disk from the SAN VM backs a clustered LVM pool | The same code path as a real SAN |
| Hardware faults (disks, fans, temperatures, network card errors) | Not covered | Not collected yet ([health and capacity](../design/health-and-capacity.md)) |
| Speed (disk and network throughput, latency) | Meaningless: everything shares one computer | Do not size anything from lab numbers |

## Simulating failures

| Real event | In the lab |
|---|---|
| A server loses power | `limactl stop -f apelora-incus-4`, then `limactl start apelora-incus-4`. `bash scripts/test-cluster/ha-drill.sh plan` prints every step of the supervised drill. The drill refuses to run without a fresh plan |
| A server loses the SAN or the other servers | Packet-filter rules on the VM, listed in the drill's plan |
| The control plane or worker restarts | `bash scripts/test-cluster/drill-worker-restart.sh` |
| A certificate expires | `bash scripts/test-cluster/rotate-identity.sh` |
| A server is added | `bash scripts/test-cluster/add-member.sh <n>`, after you register and approve the machine in Apelora, as for real servers |

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| After about 10 seconds, `Error: Database(PoolTimedOut)` | The database container is not running | Run level 1, step 1, then start the control plane again |
| `APELORA_MOCK_WORKER needs a control plane built with --features dev-worker` | The command lacks `--features dev-worker` | Copy the command in level 1, step 2 exactly |
| `APELORA_MOCK_WORKER runs a worker inside the control plane only with the mock provider` | The shell still has the lab's settings from level 2 | Open a new shell without them, or leave out `APELORA_MOCK_WORKER=1` and run the worker as in level 2 |
| A deployment stays queued | No worker is running | In level 1, start the control plane with `APELORA_MOCK_WORKER=1`. In level 2, start the worker (step 6) |
| `startup refused` with `DATABASE_URL is not set; the worker has no job queue to read` (the worker exits 1) | The worker was started outside the repository, or with an empty `DATABASE_URL` | Run it from the repository's folder, or set `DATABASE_URL` |

You may see `DATABASE_URL= cargo run -p apelora-control-plane` elsewhere. It starts the control plane without a database, so without sign-in and without a worker. It is quick to start, but nothing you deploy is carried out.

## When real servers arrive

For mini PCs, start with [build a cluster on small desktop computers](small-desktop-cluster.md).

Nothing in the lab is thrown away. The same join-token flow adds the servers, and the same tests run against them. Check these again on real servers, because the lab cannot show them:

1. Fencing through a real BMC. To read a real BMC safely, the worker's `real_ipmi` test reads the power state and refuses a wrong GUID. It switches the server off only with `APELORA_IPMI_TEST_FENCE=1`.
2. Installing machines with MAAS on real hardware.
3. The uplink and VLANs.
4. Storage and network speed.
5. The first hardware fault.

## Before you rely on it

- The simulated cluster says nothing about Incus, storage or the network.
- The Redfish and IPMI providers have been tried only against test servers, never real hardware.
- The lab's numbers say nothing about the speed of real servers.
- What is verified, how and when, is in [current state](../architecture/current-state.md).

## Further reading

- [Try it on your workstation](https://apelora.github.io/docs/start/try-it-on-your-workstation/), the website's first steps.
- [Settings reference](../architecture/SETTINGS.md), for `APELORA_MOCK_WORKER` and the Incus settings the lab's `env` file sets.
