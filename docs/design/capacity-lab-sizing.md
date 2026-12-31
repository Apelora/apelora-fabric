# Capacity: measured on the four-member lab (issue #16)

Status: measured on the disposable test cluster · Date: 2026-10-22, modules under light traffic 2026-12-29 · Scripts: `scripts/test-cluster/measure.sh`, `scripts/test-cluster/measure-load.py`

Lab figures (Lima virtual machines on one workstation), not hardware sizing. Every number is labelled *measured* or *guessed*. Use the Studio's capacity check against what servers report free; these rows say what the control plane, the worker and idle Debian system containers did on this lab.

## Assumptions

| # | Assumption | Value | Source |
|---|---|---|---|
| A1 | Members | 4 × 4 CPU, 8 GiB, aarch64 Lima VMs | given (`incus-vm.yaml`) |
| A2 | Workload | idle Debian 13 system containers, connections on OVN, no service addresses | given (the script) |
| A3 | Control plane and workers | release builds on the workstation, PostgreSQL 18 in Docker | given |
| A4 | Images | already on the members from earlier runs | measured (no first-pull time) |
| A5 | Busy modules, VMs, mixed architectures | not in this run; light traffic and one VM are [below](#modules-under-light-traffic-measured-2026-12-29), three modules [under load](#modules-under-load-on-x86-64-measured-2026-12-31) too | guessed: higher |

## Runs (measured, 2026-10-22)

| | 40 containers, 1 worker | 120 containers, 4 workers |
|---|---|---|
| Shape | 4 applications × 10 modules | 8 applications × 15 modules |
| Time to all Running | 83 s (2.1 s per instance) | 537 s (4.5 s per instance) |
| Oldest `instance.create` wait | 77 s | 531 s |
| `instance.create` attempts, mean | 40, 1.7 s | 138, 11 s (retries) |
| `network.sync` attempts, mean | 3, 3.9 s | 9, 65 s |
| ACL rule writes, mean | 32, 0.27 s | 79, 5.9 s |
| Supervisor pass (steady 120 s) | 4 passes, 56 ms | 4 passes, 176 ms |
| Incus API so far, mean | 657 calls, 140 ms | 2532 calls, 1.0 s |
| Control plane RSS idle → loaded | 17 → 22 MiB | 17 → 27 MiB |
| Workers RSS idle → loaded | 15 → 18 MiB | 50 → 80 MiB (four processes) |
| PostgreSQL growth | +112 KiB | +168 KiB |
| Placement | 10 per member | 30 per member |
| Members' extra RAM (`free -m`) | +1531 MiB, **38 MiB per container** | +4541 MiB, **37 MiB per container** |
| Incus's figure for one container | ~107 MiB (includes page cache), ~13 MiB disk | same |

The 120-container run with **one** worker did not finish: 115 of 120 Running after 995 s, `PUT /1.0/network-acls/{id}` mean 2.9 s. Four workers got all 120 Running; every `network.sync` still failed its first five attempts (Incus GET timed out at 20 s, or POST returned "already exists" / GET 404 on another member) and succeeded when retried.

Unchanged ACL rules are no longer written: 15 `network.sync` attempts wrote rules 82 times for 120 modules, not 15 × 120.

## Derived

- **Apelora's own processes** are small: tens of mebibytes, and PostgreSQL grew by a fraction of a mebibyte. They are not the sizing problem on this lab.
- **Reconcile:** a supervisor pass at 120 instances is 0.2 s of a 30 s interval. One worker's leader pass covers it. The metric to watch is `apelora_supervisor_pass_duration_seconds`.
- **The bottleneck is Incus writes**, especially ACL rule replacement, once a cluster holds about a hundred objects. Job time is Incus time plus queue wait (one job at a time per worker when this was measured; four at once by default since A5, [ADR 0026](../adr/0026-jobs-run-side-by-side-recovery-first.md)).
- **Per idle Debian system container on a member:** about **40 MiB RAM** as the kernel counts it, about **15 MiB disk**. Incus's own memory column is larger because it includes page cache. A busy module or a VM is a different number; this run does not provide one.
- **30 idle containers per 8 GiB lab VM** used about 2 GiB extra (~25 % of the VM). That is headroom on this lab, not a promise on hardware.

## Decision

One control plane, a few workers and one PostgreSQL cover this lab with large headroom. Size **members** from what they will run: start from ~40 MiB RAM and ~15 MiB disk per idle Debian system container, add the OS and Incus, and believe the Studio's comparison with free space. Revisit when `network.sync` p95 grows or ACL writes take seconds (`apelora_incus_request_duration_seconds` for `PUT /1.0/network-acls/{id}`, `apelora_worker_job_duration_seconds` for `network.sync`). Hardware and mixed architectures are still **NOT YET VERIFIED**.

## Modules under light traffic (measured, 2026-12-29)

REAL INCUS TESTED on the same four VMs (Incus 7.8, aarch64), in a quiet hour of the 72-hour test: 45 instances of eight applications, 15 readings over 14 minutes, no failure injected.

| # | Assumption | Value | Source |
|---|---|---|---|
| B1 | Traffic | 0.5 answered requests per second to each of eight services, 2 per second to three | measured, from the test's own log |
| B2 | Data | test data only: databases of a few MiB, two days of metrics in Prometheus | given |
| B3 | Own memory | anonymous and kernel memory of the container's control group; for the VM, the memory of its QEMU process | measured |
| B4 | Cache | file cache of the container's control group, which the kernel takes back when memory is short | measured |

PostgreSQL's own memory is too low in this table: its shared buffers were counted as cache. [Under load](#modules-under-load-on-x86-64-measured-2026-12-31) has them.

| Module | Instances | Own memory, MiB each | Cache, MiB each | CPU, thousandths of one CPU each |
|---|---|---|---|---|
| NGINX | 20 | 3 to 4 | 0 to 17 | 0.1 to 0.4 |
| Memcached, NATS, Valkey | 4 | 2 to 9 | 15 to 20 | 0.2 to 2.0 |
| PostgreSQL | 3 | 8 to 9 | 66 to 68 | 0.8 to 2.7 |
| Alertmanager, Blackbox exporter | 2 | 17 to 21 | 25 to 38 | 0.5 to 0.7 |
| Prometheus | 1 | 66 | 137 | 5.9 |
| Uptime Kuma | 3 | 121 to 131 | 149 to 167 | 0.6 to 9.1 |
| Linux systems (containers) | 9 | 3 to 36 | 5 to 190 | 0 to 2.7 |
| Linux base (virtual machine, limit 512 MiB) | 1 | 517 | in the guest | 16.5 |

Not in the table: the DNS resolver (18 MiB) and one program of our own.

| Server | Instances | Used in all, MiB | Their own memory, MiB | Everything else, MiB | Of that `incusd` | CPU busy |
|---|---|---|---|---|---|---|
| Member 1, with Apelora and PostgreSQL | 14 | 1737 | 224 | 1513 | 486 | 3.5 % |
| Member 2 | 15 | 1513 | 138 | 1375 | 494 | 2.5 % |
| Member 3 | 10 | 1432 | 179 | 1253 | 391 | 1.5 % |
| Member 4, with the VM | 6 | 1767 | 780 | 987 | 302 | 1.5 % |

*Used in all* is the total less what the kernel reports as available, so cache that can be given back does not count.

What this says:

- **At this load the server's own share is larger than its modules'.** The operating system, Incus and OVN used 1.0 to 1.5 GiB on every server, and 45 instances together 1.3 GiB. Plan 2 GiB for them: 1.5 GiB, plus a third for growth (guessed; `incusd` had run for under two hours).
- **A virtual machine costs its whole memory limit**, here 512 MiB and 5 MiB more. A container costs what it uses. This is one VM that had run for days; [ten new ones](#ten-virtual-machines-measured-2026-12-31) used less at first.
- **CPU is not what limits this load.** The busiest server used 3.5 % of its four CPUs.
- **These are floors.** A database with real data, or a site with real traffic, needs more. Two requests per second is not a busy site.

Rule for a server: 2 GiB, plus the memory limit of each virtual machine, plus the own memory of each container at its busiest, and a quarter of the total free (guessed) for cache and for modules that restart there after another server fails. The metric to watch is each server's memory in use of its total, on the Console's Health page.

## Ten virtual machines (measured, 2026-12-31)

REAL INCUS TESTED on the same four VMs (Incus 7.8, aarch64, `v0.1.0-alpha.35`), beside the 45 instances that run there, with `scripts/test-cluster/measure-vms.py --apply`: ten Linux base modules (Debian 13, one CPU, memory limit 512 MiB), deployed as one application, read twice a minute apart while they had nothing to do, and deleted.

| Measured | Value |
|---|---|
| Memory of one machine's QEMU process | 347 to 519 MiB, 408 on average |
| Memory less available on a server | 390 MiB with one machine, 1,243 to 1,437 MiB with three |
| CPU of one idle machine | 12 to 21 thousandths of one CPU |
| Placed by Incus | 3, 3, 3 and 1 on the four servers |
| Created and started by Apelora | all ten within 55 s, four at a time |
| Deleted | all ten in 7 s |

What this says:

- **Plan the whole memory limit of each virtual machine**, as before. A new machine starts at about 70 to 100 % of it and does not give memory back; the one that has run for days uses all of it.
- **An idle virtual machine uses more CPU than a Linux container** (12 to 21 thousandths of one CPU, against 0 to 3 in the table above), and still little: about sixty of them would take one CPU.
- **Not usable from this run: how long a machine takes to boot.** The first had an address after 220 s and the last after 601 s, but these are virtual machines inside virtual machines, and other work took about 11 of the computer's 18 cores. Disk is not usable either: Incus reported 10 to 201 MiB for each machine, and the servers' free space changed by more than that for other reasons.

## x86-64, one server in CI (measured, 2026-12-31)

REAL INCUS TESTED on GitHub runners (Incus 7.8 with OVN, `v0.1.0-alpha.36`, [run 1](https://github.com/Apelora/apelora-fabric/actions/runs/53012607668), [run 2](https://github.com/Apelora/apelora-fabric/actions/runs/53013992353)) with `scripts/ci/install-guide.mjs`: a virtual machine with 4 CPUs (Intel Xeon Platinum 8370C in run 1, Xeon 6975P-C in run 2) as the only Incus server, and Apelora with PostgreSQL 17 on a Debian 13 virtual machine that runs on that server. One reading of each value per run.

| Apelora host, with the first application (two NGINX replicas) running | Run 1 | Run 2 |
|---|---|---|
| Control plane | 32 MiB | 32 MiB |
| Worker | 20 MiB | 20 MiB |
| PostgreSQL, all processes | 106 MiB | 105 MiB |
| The whole machine, memory in use | 509 MiB | 519 MiB |
| The whole machine, disk in use | 1.4 GiB | 1.4 GiB |
| The database | 10 MiB | 10 MiB |

| Twenty idle Debian 13 containers | Run 1 | Run 2 |
|---|---|---|
| Server memory in use, more than before | 517 MiB, 26 MiB per container | 420 MiB, 21 MiB per container |
| Own memory of one container | 18.6 to 18.7 MiB | 19.3 to 19.4 MiB |
| From the request to all running | 20 s | 13 s |

What this says:

- **The recommended Apelora host (2 CPUs, 4 GiB, 20 GiB) has room to spare** at this size: about an eighth of its memory is in use.
- **Keep planning 40 MiB per idle Debian container.** Here it was 21 to 26 MiB, on the ARM64 lab 37 to 38 MiB. The two differ in more than the processor (the kernel and the number of servers, for example), so the difference says nothing about x86-64 itself.
- **Not hardware.** The server is a shared virtual machine: use its times only to see that nothing hangs. Physical servers are still NOT YET VERIFIED; modules under load are [below](#modules-under-load-on-x86-64-measured-2026-12-31).

## Modules under load on x86-64 (measured, 2026-12-31)

REAL INCUS TESTED on a GitHub runner (4 CPUs, AMD EPYC 9V74, Incus 7.8 with OVN, `v0.1.0-alpha.36`, [run](https://github.com/Apelora/apelora-fabric/actions/runs/53042594635)) with `scripts/ci/busy-modules.mjs`. One Debian module sent requests over its cable to one module at a time, as fast as it could, for about 20 seconds each. No request failed. One run.

| # | Assumption | Value | Source |
|---|---|---|---|
| C1 | Limits | the catalog's defaults: NGINX 1 CPU and 512 MiB, Valkey 1 CPU and 1 GiB, PostgreSQL 2 CPUs and 2 GiB | given |
| C2 | Client | one Debian module with 1 CPU, on the same server | given |
| C3 | Own memory | anonymous, kernel and shared memory of the container's control group, read twice a second | measured |

| Load | Answered per second | Processor time each | CPUs busy | Own memory before | Own memory, highest | File cache |
|---|---|---|---|---|---|---|
| NGINX: its small start page, 50 connections kept open | 11,473 | 57 µs | 0.7 | 4 MiB | 4 MiB | 13 MiB |
| Valkey: SET and GET of 100 bytes, 50 connections | 67,449 | 13 µs | 0.9 | 4 MiB | 20 MiB | 20 MiB |
| PostgreSQL: one row by its key, of 1,000,000, 10 connections | 27,823 | 33 µs | 0.9 | 24 MiB | 168 MiB | 394 MiB |
| PostgreSQL: a transaction with five statements, 10 connections | 631 | 472 µs | 0.3 | 161 MiB | 171 MiB | 396 MiB |

What this says:

- **Plan 200 MiB for a PostgreSQL that works, and more with many connections or large queries.** 171 MiB measured with ten connections, rounded up. Its default shared buffers fill as soon as there is data to read.
- **For NGINX and Valkey, processor time matters more than memory.** With one CPU, NGINX can answer at most about 17,000 such small pages per second (1,000,000 µs ÷ 57 µs), without TLS. Valkey's memory grows with its data: here at most 100,000 keys of 100 bytes.
- **Not the modules' limits.** The client had one CPU and shared the server with them. The database's changes waited for the runner's disk, so 631 per second says nothing about your disks.
- **The processor changes the time per request.** An earlier run on another processor (AMD EPYC 9V45) measured 40 µs for NGINX and 11 µs for Valkey. Compare only runs on the same processor.
