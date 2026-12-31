# Capacity: the API, the job queue and PostgreSQL under load

Status: measured on one workstation with the mock cluster · Script: `scripts/load/api-load.mjs` · Evidence: MOCK VERIFIED

This measures Apelora's own part: the control plane, the job queue and PostgreSQL. It does not measure Incus or your servers. The mock cluster answers at once, so a page that needs inventory, and every job, takes longer on a real cluster. For servers, see [lab sizing](capacity-lab-sizing.md).

Every request here comes from one administrator, and the database has no history. Most people are limited to their organisation, and an installation in use has a long history. [Many people at once](capacity-many-people.md) measures that, and it is the better guide to how many people one control plane serves.

## Assumptions

| # | Assumption | Value | Source |
|---|---|---|---|
| A1 | Machine | 18 CPUs (Apple M5 Max), 128 GiB; PostgreSQL 18 in Docker with its default settings | given |
| A2 | Other work on the machine | a load average of 12 to 18 during the runs | measured |
| A3 | Applications | 5 modules with 2 instances each, connections not enforced | given |
| A4 | Processes | one control plane (release build) with the worker inside it, 10 database connections, 4 job slots | given (defaults) |
| A5 | Each figure | 5 seconds of requests, from the same machine, without TLS | given |

The load generator, PostgreSQL and Apelora share the machine, so the figures are what this machine did, not a limit. One run each: read them to about one significant figure.

## Results

Requests per second, and the time within which 95 % of them were answered, with 16 requests under way at once. No request failed.

| Request | 100 applications, 1,000 instances | 500 applications, 5,000 instances |
|---|---|---|
| The list of applications | 350/s, 54 ms | 100/s, 200 ms |
| One application's page | 580/s, 33 ms | 460/s, 60 ms |
| The status of an open design | 940/s, 23 ms | 670/s, 31 ms |
| All instances | 2,800/s, 7 ms | 790/s, 22 ms |
| Recent jobs | 260/s, 71 ms | 200/s, 88 ms |
| Plan a deployment | 570/s, 45 ms | 580/s, 37 ms |
| Instance jobs, mock cluster | 110/s | 100/s |
| Memory of the process, with the mock cluster in it | 91 MiB | 314 MiB |
| Database | 13 MiB | 20 MiB |

With one request at a time, 95 % of every request above was answered within 35 ms, at both sizes.

## What the first runs found

| Problem | Before | After |
|---|---|---|
| Claiming a job compared every waiting job with the whole job table, once PostgreSQL reused its plan | 0.9 s for one claim with 4,100 jobs waiting; 7 jobs/s for 5,000 instances | 3 to 10 ms for one claim; 100 jobs/s |
| The list of applications asked the database about each application | 630 ms for one person with 500 applications; 2.8 s with 16 requests at once | 29 ms; 160 ms |

The times of the second row are medians. The first problem matters most when many instances need recovery at once. A test with 10,000 jobs in the queue guards it (`claim_tests.rs`).

## Derived

- **People.** The Studio's list of applications and an application's page ask again every 5 seconds: 0.2 requests per second for each open page. At 500 applications, 60 % of 100 lists per second is 60 ÷ 0.2 = 300 administrators looking at the whole list at the same time. At 100 applications it is about 1,000.
- **Bandwidth.** The list is 122 KiB for 100 applications and 608 KiB for 500, uncompressed. 300 people looking at the longer one is 60 × 608 KiB ≈ 36 MiB/s. Paging the list is the next step for installations of that size.
- **Jobs.** The queue hands out far more jobs than Incus carries out: on the lab, one `instance.create` took 1.7 s, so four slots do about 2 a second. Incus is the limit, not the queue.

## Decision

One control plane, one worker process and one PostgreSQL carry the target of 3 to 10 servers (up to about 1,000 instances) with large headroom. A second control plane is for availability, not for speed.

Look again when the list of applications takes more than half a second (`apelora_http_request_duration_seconds`), or when jobs that are due wait while slots are free (`apelora_jobs_oldest_runnable_age_seconds`).

**Not measured:** a real cluster behind the API, the worker as a process of its own, several control planes, TLS, enforced connections, many open terminals, a load over hours, and other hardware.

## Run it

You need Docker, Node.js and Rust. The script makes a database of its own in the development PostgreSQL and drops it at the end. Nothing leaves your machine.

```sh
docker compose -f infra/dev/compose.yaml up -d
cargo build --release -p apelora-control-plane --features dev-worker
APPS=100 SECONDS=5 node scripts/load/api-load.mjs
```

`APPS`, `MODULES`, `REPLICAS`, `SECONDS` and `CLIENTS` (default `1,16`) change the shape. `--json <file>` also writes the result as JSON. It exits with 1 when a request failed.
