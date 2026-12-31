# Capacity: many people at once

Status: measured on one workstation with the mock cluster · Script: `scripts/load/people.mjs` · Evidence: MOCK VERIFIED

This measures what one control plane and its database do when thousands of people have a page open. The [earlier note](capacity-api-load.md) asked with one administrator on an empty database, and missed what is described here.

## Assumptions

| # | Assumption | Value | Source |
|---|---|---|---|
| A1 | Machine | 18 CPUs (Apple M5 Max), 128 GiB; the control plane and PostgreSQL 18 in containers beside each other | given |
| A2 | Other work on the machine | heavy: a load average of 50 to 75 on 18 CPUs | measured |
| A3 | Size | 500 applications with 2,000 instances, in 100 organisations | given |
| A4 | History | 300,000 jobs over 90 days, 1 million audit events over a year | guessed |
| A5 | People | each has a session, an organisation and roles of their own | given |
| A6 | Pages open | of 100 people: 45 the applications, 20 one application, 20 a design, 8 the operations, 4 the audit log, 3 their own details | guessed |
| A7 | Questions | each open page asks every 5 seconds | the screens |
| A8 | Database connections | 10, the default, and 40 | given |

The simulated people, the control plane and the database share the machine. Read the figures to one significant figure.

## Results

"Before" is the release `v0.1.0-alpha.34`, whose screens asked again without waiting for an answer. A question fails when it has no answer after 30 seconds. Everybody together asks 100 questions a second with 500 people, 400 with 2,000 and 1,000 with 5,000.

| People | Version | Connections | Answers per second | Half within | 95 % within | Failed | Memory |
|---|---|---|---|---|---|---|---|
| 500 | before | 10 | 15 | 16 s | 28 s | 1,256 | 2.9 GiB |
| 500 | now | 10 | 100 | 0.2 s | 0.7 s | 0 | 104 MiB |
| 500 | now | 40 | 100 | 0.06 s | 0.4 s | 0 | 99 MiB |
| 2,000 | before | 10 | 9 | 33 s | 100 s | 6,705 | 6 GiB |
| 2,000 | now | 10 | 95 | 14 s | 27 s | 86 | 260 MiB |
| 2,000 | now | 40 | 400 | 0.1 s | 2 s | 0 | 174 MiB |
| 5,000 | now | 10 | 250 | 13 s | 18 s | 47 | 358 MiB |
| 5,000 | now | 40 | 590 | 4 s | 10 s | 0 | 351 MiB |

The runs took place one after the other while the other work on the machine changed. That is why 5,000 people got more answers than 2,000 with 10 connections. To compare the connections fairly, two control planes took turns on one database with 200 requests at once: 40 connections gave 1.3 times as many lists of applications, 1.7 times as many lists of jobs and 1.3 times as many small answers.

With 5,000 people and 40 connections, the control plane used 1.1 CPUs and the database 2.7.

Reports, while 500 people work (10 connections):

| Report | Size | Before | Now |
|---|---|---|---|
| Access review | 4.4 MiB, about 15,000 rows | 9.5 s | 0.8 s |
| Audit export | 318 MiB, a million events | 62 s | 21 s, the first line after 0.1 s |
| Support bundle | 0.1 MiB | 0.2 s | 0.2 s |

On a real cluster of four virtual servers, 16 people opened the list of its 45 instances at once. Half of them waited 2.4 to 3.1 seconds before, and 0.5 to 1.2 seconds now.

## What was slow, and what changed

| Cause | Change |
|---|---|
| The lists of jobs and the audit log read their whole table, because most people may see only a part of it. | Indexes for each question a page asks (migration 0057). `history_tests.rs` fails when such a statement reads a whole table again. |
| The access review looked through all sessions once for every person. | It counts them once for everyone. |
| Every page read all instances from Incus. | One reading serves everyone for two seconds ([ADR 0041](../adr/0041-readings-of-the-cluster-are-kept-for-seconds.md)). |
| A page took a new database connection for each statement, which costs two more trips. | One connection for a page's statements. |
| Every request recorded the use of its session. | Once a minute. |
| The Studio asked again before the last answer had arrived, and then dropped that answer. | One question at a time. Hidden pages ask nothing. |

## Heavy work

Work that takes long runs in the worker, not in a request. Deployments, network changes, and backups and exports of volumes are jobs with retries. The worker also sends the notifications of alerts, and tries again when the receiver does not answer. Apelora sends no e-mail and makes no PDF files or pictures, so there is nothing of that kind to move.

Three reports are made while the person waits, and stay so. The audit export is sent as it is read, so its size does not matter to memory. The access review and the support bundle are quick enough (above). Keeping finished reports for a later download would put a second copy of who may do what, and who did what, on a disk that then needs protection of its own.

## Decision

One control plane serves 500 people with the default settings. For more, set `APELORA_DATABASE_MAX_CONNECTIONS=40` on the control plane; it then kept up with 2,000. PostgreSQL's `max_connections` must have room for the sum over all services. With 5,000 people pages still answer, but late: they need more CPUs or a second control plane.

The default stays 10. PostgreSQL allows 100 connections unless told otherwise, and two control planes, two workers, a backup and an administrator have to fit.

Nothing turns requests away when there are too many. The screens ask one question at a time, so a slow server gets fewer questions, and no request failed in the runs with 40 connections.

Look again when 95 % of the lists of applications take more than half a second (`apelora_http_request_duration_seconds`).

**Not measured:** several control planes under this load, TLS, a load over hours, and other hardware.

## Run it

You need Docker, Node.js and Rust. The script starts a PostgreSQL container of its own and removes it at the end. Nothing leaves your machine.

```sh
cargo build --release -p apelora-control-plane --features dev-worker
PEOPLE=500,2000 node scripts/load/people.mjs
```

On a Mac, build the program for Linux and give its path in `LINUX_BINARY`. It then runs beside its database. Otherwise the script measures Docker's port forwarding. `APPS`, `ORGS`, `JOBS`, `AUDIT` and `SECONDS` change the shape, and `--json <file>` also writes the result as JSON. The script exits with 1 when a request failed.
