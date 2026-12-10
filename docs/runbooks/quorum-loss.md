# The cluster loses quorum

Use this page when a majority of the cluster's database members is down. It tells you what still works, how to recover when the members come back, and what to do if they never will.

Incus keeps the cluster's state in a database that is copied across several members. The members that vote on changes to it are the **database voters** (`database` role). A majority of the voters must be reachable for any change to happen. Losing that majority, for example two of three voters, is called losing **quorum**. Every change to the cluster then stops, but the instances keep running.

## Before you start

- You can open **Servers → Members** in the Fabric Console.
- You have a root shell on the surviving members, and can reach the lost members' consoles or power.
- For a permanent loss, you can stop the Apelora deployment worker.

## What you see

- **Instances keep running and serving.** Service addresses (OVN load balancers) keep forwarding requests.
- **Apelora reports Incus as unavailable instead of guessing.** API calls that read Incus fail with HTTP 502. The Fabric Console and the Studio show the error, not old data. See Details for the exact errors.
- **Queued deployments wait.** The worker's jobs fail and are retried with back-off.
- **The replica supervisor skips its passes.** It never acts on an inventory it cannot read.
- On a surviving member, `incus cluster list` hangs.

## Temporary loss: the members come back

1. **Find out why the voters are down:** power, the network between members, or a disk.
2. **Bring them back.** Do **not** remove members or force a recovery while they may still return.
3. **Wait for the database to regain quorum.** It does so as soon as a majority of voters is back. You should see the API answer again within seconds of the members booting, and every member Online with the same roles as before.
4. **Check in the Fabric Console:**
   - **Servers → Members** lists every member Online, and the cluster database as **Majority safe**;
   - **Servers → Preflight** passes;
   - **Workloads → Operations** shows queued jobs completing.

   The supervisor resumes on its next pass.

## Permanent loss: the members will not come back

Do this only when a majority of voters is lost for good. It changes the cluster's database membership.

1. **Back up the cluster database.** On each surviving member, copy `/var/lib/incus/database` to a safe place.
2. **Stop the Apelora deployment worker,** so nothing is queued against a cluster being repaired.
3. **Stop the Incus daemon on every surviving member.**
4. **Recover the database on one surviving voter.** Read the Incus documentation for the release pinned in `upstream.lock.yaml` first.

   **Warning:** this rewrites the cluster's database membership. Run it on one voter only.

   ```sh
   incus admin cluster recover-from-quorum-loss
   ```

5. **Start the Incus daemon on that voter, then on the other surviving members.**
6. **Remove each lost member.** Set its name first:

   ```sh
   MEMBER=node-2
   ```

   **Warning:** the instances on a lost member are gone with it. This deletes their records.

   ```sh
   incus cluster remove --force "$MEMBER"
   ```

7. **Start the Apelora worker again.** The supervisor recreates stateless replicas. Single-instance and stateful modules need their data restored from backups.
8. **Add new members until there are three voters again.** Use Apelora's enrolment: [Add a server to the cluster](member-join.md).

## Prevent it

- Keep three or more voters, in separate failure domains (power, rack, network).
- Keep their clocks and their network healthy.
- Losing one voter is survivable. Losing two at once is not.

## Details

**Errors while Incus is unavailable:**

| Error | After about |
|---|---|
| `incus_api_error` "context deadline exceeded" | 5 s |
| `incus_unreachable` | 20 s |

Both are HTTP 502 answers from the Apelora API.

## Before you rely on it

- A temporary loss has been tried on a test cluster: two of three voters were stopped at once and started again. A test instance answered throughout, and the cluster was back within 10 seconds of the members booting.
- Recovering from a permanent loss has not been tried: it rewrites the cluster's database membership. Read the Incus documentation for your release before you start.

## Further reading

- The Incus documentation on recovering a cluster, for the release pinned in `upstream.lock.yaml`.
- [Reading quorum, and a rolling Incus upgrade](incus-rolling-upgrade.md): how to read the cluster database's state on **Servers → Members**.
