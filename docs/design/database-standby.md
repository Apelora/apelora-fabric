# A standby for Apelora's database

Status: agreed, built   Review item: B2   Date: 2026-12-26

## 1. Problem and scope

Several control planes and workers survive the loss of a host ([guide](../guides/several-control-planes.md)). They share one PostgreSQL server, so losing that server still stops every change, every sign-in and every recovery.

**Goals**

- A second PostgreSQL server takes over when the first is lost, and the services follow without a restart.
- No change that Apelora confirmed is lost ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 2, asks for a synchronous standby).
- Two servers never both take changes.
- The gap is measured, with clients asking throughout.

**Not in this item:** a standby on another site (B11), more than one writing server, and reading from the standby.

## 2. What happens today when the database's host vanishes

Measured on one workstation with the simulated cluster: a control plane, PostgreSQL 18 in a container whose network was taken away for 40 s, and five clients. MOCK VERIFIED.

| | Result |
|---|---|
| Readiness | 503 within 2 s, so a load balancer sees it |
| Requests | 503 after 30 s: the pool tests each connection before it hands it out, and gives up after its default of 30 s |
| When the same address answers again | Every waiting request went on at once. Nothing was restarted |

Not measured yet: a request whose statement is running at that moment, and the connections that only listen for notifications. The driver sets no TCP keepalive and no limit of its own, so both may wait far longer. The idle checks (2 s in the worker, a minute for sign-in settings) cover for a listener that hears nothing.

## 3. Options

**How the services find the server that takes changes**

| Option | For | Against |
|---|---|---|
| **A. `DATABASE_URL` names both servers; Apelora uses the one that is not in recovery** (chosen) | Nothing to install. The form `host1:5432,host2:5432` is PostgreSQL's own, so `psql` and `pg_dump` read it too. Each server keeps its own name in its certificate. It works with any way of promoting the standby | The driver takes one server, so Apelora chooses and points its pool at it (the pool allows that while it runs) |
| B. An address that moves between the servers | No change in Apelora | Two servers can both hold the address when they lose sight of each other. One certificate must fit both |
| C. A proxy in front of both | No change in Apelora | One more part to run twice, to secure and to upgrade |

**Who promotes the standby**

| Option | For | Against |
|---|---|---|
| **1. A person, with one command** (chosen first) | Two servers are enough. A person can see whether the first server is really gone | Takes as long as the person does |
| 2. A failover manager with three voters | Seconds, at any hour | A third host, and a consensus store to run and upgrade |

Two servers alone cannot tell a lost partner from a cut cable, so nothing on two servers may promote by itself. Option A follows either, so option 2 can come later without a change in Apelora.

## 4. Design

Decided in [ADR 0038](../adr/0038-the-services-follow-the-database-server-that-takes-changes.md): option A, with a person who promotes, synchronous replication, and services that start again on the new server. An earlier version of this note pointed the running service at the new server. The driver rules that out: it tests a connection without a time limit when the connection is given back, so one that was busy when its server vanished keeps its place in the pool until TCP gives up.

The plane's record ([ADR 0027](../adr/0027-one-plane-drives-a-cluster.md)) stays as it is: a synchronous standby is the same database, not an older copy, so it needs no `plane advance`.

## 5. What was found out

MOCK VERIFIED on one workstation, PostgreSQL 18 in containers, the simulated cluster.

| Question | Answer |
|---|---|
| And with TLS, workers and real instances? (`scripts/test-cluster/two-databases.sh`: a control plane and a worker on each of two lab machines) | Counted from the command that promotes: with the first machine cut off, reading was back after 13 and 17 s, and changes after 14 and 18 s. With PostgreSQL killed on a machine that still answers, both were back after about 3 s. In two runs 1,846 applications were created and 58 deployed, and none was lost. Each deployment had exactly one running instance |
| Does a first server that is cut off from the standby, but still reaches Incus, do harm? | No. Its worker logged `jobs and recovery wait until the standby is back`, and finished no job until it was back and had moved to the other server |
| Where does the time after a promotion go? | The script asks the lost server once more, for up to 3 s. A service notices the promotion at its next question: a server that vanished makes each round 4 s long. systemd starts it again after 2 s, and it asks both servers once more, for up to 3 s. A shorter limit would save a few seconds, and could make a service choose the old first server because the new one was slow to answer, so it stays |
| How long are changes away? (`scripts/ops/test-db-standby.sh`: two control planes with ten connections each, four clients that read and thirty that deploy) | The first server vanished, and the standby was promoted 5 s later. Changes were accepted again 2.7 s after the promotion, 7.7 s after the loss |
| Is a confirmed change ever lost? | No: 15,995 deployments were accepted in that run, and each was on the promoted server once |
| What happens while the standby is lost? | The first changes wait, and go through when it is back. After about four seconds new ones are refused with `503 changes_wait`. Reading goes on: of 510 reads, 4 begun in the first six seconds found every connection taken and failed after 10 s, and none after that. It did not at first. Every signed-in request records when its credential was used, and that write waited too; now it does not |
| Does an ordinary role see that the standby is away before any change waits? | Yes: it may read the setting and see whether a standby is connected |
| Does the statement limit cut that wait short, and confirm a change that only one server has? | No. With a limit of 2 s, a commit still waited after 8 s, in the simple and the extended protocol |
| May the services' role read the timeline, and see that its own commits wait? | Yes, both |
| What does the promoted server need? | `ALTER SYSTEM RESET synchronous_standby_names` before the promotion: its copied settings name a standby that it does not have, and every change would wait |

## 6. Slices

1. **Done:** the services choose and follow the server; the backup scripts read the same URL; the test and the drill above.
2. **Done:** while the standby is away the control plane refuses changes and goes on reading, and an administrator sees why in **Health**, the log, a metric and an example collector rule. An alert of Apelora's own cannot say it, because raising it is a change that waits too. Runbook: [changes wait for the database's standby](../runbooks/api-outage.md#changes-wait-for-the-databases-standby).
3. **Done:** `scripts/ops/db-standby.sh` sets up a standby, says how the pair is, promotes, lets the first server go on alone, and makes the old server the new standby. It is for Debian's and Ubuntu's packages, and copies over TLS only. It refuses to promote while the first server answers, and to copy older data over newer. Test: `scripts/ops/test-db-standby-setup.sh`.
4. **Done:** a drill on two lab machines with TLS, a worker on each and real instances (`scripts/test-cluster/two-databases.sh`), and [the guide](../guides/database-standby.md).

Open: a standby that takes over by itself. It needs a third server to judge which of the two is lost.
