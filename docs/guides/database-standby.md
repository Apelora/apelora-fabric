# A standby for Apelora's database

This page is for the administrator of an Apelora installation who does not want to lose Apelora with one database server. After it, a second PostgreSQL server has every change that Apelora confirmed. When the first server is lost, you tell the second one to take over, and the services follow it by themselves.

**What it costs.** A change is confirmed only once both servers have it. So while the second server is away, Apelora takes no changes: you can look at everything, but not sign in, deploy or edit. You bring the server back, or let the first one go on alone with one command.

**A person decides.** Two servers cannot tell a lost partner from a cut cable, and two servers that both take changes would drift apart. So the second one never takes over by itself.

A standby is not a backup: a mistake reaches it within milliseconds. Keep [your backups](../runbooks/apelora-database-backup.md).

## Before you start

- [ ] **A working installation**, made with [install Apelora](installing-apelora.md), on a release newer than `v0.1.0-alpha.26`.
- [ ] **Two servers for PostgreSQL**, on different hardware, outside the Incus cluster, with Debian 13 and the same major version of PostgreSQL. They can be the two hosts that [run your control planes](several-control-planes.md). The first is the one that has Apelora's database now.
- [ ] **A DNS name for each**, or a line for each in `/etc/hosts` on every machine named here. The examples use `db-a.example.internal` and `db-b.example.internal`.
- [ ] **A server certificate for each name**, from one certificate authority, and that authority's certificate. The install guide says [what the certificate must look like](installing-apelora.md#on-another-server-over-tls).
- [ ] **Free disk space** on the second server for the whole database, and 2 GiB more on both.
- [ ] **A root shell** on both servers and on every Apelora host.
- [ ] **A recent backup.**

## Values

| In the examples | What it is |
|---|---|
| `db-a.example.internal`, `10.0.10.5` | The first server: its name and address |
| `db-b.example.internal`, `10.0.10.6` | The second server: its name and address |
| `10.0.10.5`, `10.0.10.6` | The Apelora hosts. Here they are the same two machines |
| `17` | PostgreSQL's major version |

## 1. Make both servers reachable over TLS

Do this on both servers. On the first one, some of it may be done already.

1. **Install PostgreSQL** on the second server: `apt-get install -y postgresql`. Create nothing in it.
2. **Install the certificates.** `server.crt` and `server.key` are this server's own. `db-ca.crt` is the authority's:

   ```sh
   install -d -m 0750 -o postgres -g postgres /etc/postgresql/tls
   install -m 0644 -o postgres -g postgres server.crt /etc/postgresql/tls/server.crt
   install -m 0600 -o postgres -g postgres server.key /etc/postgresql/tls/server.key
   install -d -m 0755 /etc/apelora
   install -m 0644 -o root -g root db-ca.crt /etc/apelora/db-ca.crt
   ```

3. **Turn TLS on, and listen on this server's own address:**

   ```sh
   ME=10.0.10.5
   cat >/etc/postgresql/17/main/conf.d/apelora.conf <<EOF
   listen_addresses = 'localhost,$ME'
   ssl = on
   ssl_cert_file = '/etc/postgresql/tls/server.crt'
   ssl_key_file = '/etc/postgresql/tls/server.key'
   EOF
   ```

   On the second server, set `ME=10.0.10.6`.
4. **Let the Apelora hosts in**, on both servers, because each may take changes one day. PostgreSQL does not copy this file from one server to the other:

   ```sh
   for from in 10.0.10.5 10.0.10.6; do
     echo "hostssl    apelora    apelora,apelora_service    $from/32    scram-sha-256" >>/etc/postgresql/17/main/pg_hba.conf
   done
   ```

5. **Open TCP 5432** in each server's firewall, for the other server and the Apelora hosts only.
6. **Restart PostgreSQL.** On the first server Apelora is away for a few seconds:

   ```sh
   systemctl restart postgresql && sleep 2 && ss -ltn | grep 5432
   ```

   You should see the server's own address with port 5432.
7. **Put the script in place** on both servers. It is in `apelora-install-files-<tag>.tar.gz`, under `scripts/ops/`:

   ```sh
   install -D -m 0755 scripts/ops/db-standby.sh /opt/apelora/ops/db-standby.sh
   ```

## 2. Set up the standby

1. **On the first server**, let the second one copy it:

   ```sh
   /opt/apelora/ops/db-standby.sh allow-standby db-b.example.internal
   ```

   You should see `db-b.example.internal may now copy this server.`
2. **Copy the password file** to the second server. It lets a server copy the whole database, so keep it from everybody else:

   ```sh
   scp -p /var/lib/postgresql/apelora-standby.pass root@db-b.example.internal:/var/lib/postgresql/
   ssh root@db-b.example.internal 'chown postgres:postgres /var/lib/postgresql/apelora-standby.pass; ls -l /var/lib/postgresql/apelora-standby.pass'
   ```

   You should see `-rw------- 1 postgres postgres`.
3. **On the second server**, copy the first one and follow it:

   ```sh
   /opt/apelora/ops/db-standby.sh become-standby db-a.example.internal
   ```

   You should see `This server now follows db-a.example.internal.` If the second server has databases of its own, the script stops and changes nothing.
4. **On the first server**, make a change wait until both servers have it:

   ```sh
   /opt/apelora/ops/db-standby.sh require-standby
   /opt/apelora/ops/db-standby.sh status
   ```

   You should see `Its standby is connected` and `A change is confirmed once the standby has it`.

## 3. Tell Apelora about both servers

Do this on every Apelora host.

1. **Name both servers in `DATABASE_URL`**, in `/etc/apelora/apelora.env` and in `/etc/apelora/migrate.env`. Keep the role, the password and the database, and change only what comes after the `@`:

   ```text
   @db-a.example.internal:5432,db-b.example.internal:5432/apelora?sslmode=verify-full&sslrootcert=/etc/apelora/db-ca.crt"
   ```

2. **Do the same for your backups**, in the file that holds their `DATABASE_URL`. The backup script then reads whichever server takes changes.
3. **Restart the services**, one host after the other:

   ```sh
   systemctl restart apelora-control-plane apelora-deployment-worker
   sleep 3
   curl -fsSk https://127.0.0.1:8080/api/v1/ready || curl -fsS http://127.0.0.1:8080/api/v1/ready; echo
   ```

   You should see `{"status":"ready"}`.
4. **Open the Console → Health.** The database is **Healthy**.

## 4. Watch it

Apelora's own alerts cannot tell you that the standby is away: raising one is a change, and it waits too. Choose at least one of these:

- Collect Apelora's metrics, and load the [example rules](../architecture/MONITORING.md#example-alert-rules-infraobservealertsyml). `ApeloraChangesWaitForStandby` tells you.
- Run `db-standby.sh status` on the first server every few minutes from the monitoring you have. It ends with exit status 1 when something needs you.

## 5. Try it

Do this before you depend on it, at a quiet time. It takes about ten minutes.

1. **Lose the standby.** On the second server: `systemctl stop postgresql`. In the Console, open **Health**. Within a few seconds the database is **Down**, because changes wait. Start it again: `systemctl start postgresql`. **Health** is healthy again by itself.
2. **Switch on purpose**, as in [move Apelora to the other server](#move-apelora-to-the-other-server-on-purpose), and switch back.

## When the standby is lost

**Health** shows the database as **Down**, and changes answer `503 changes_wait`. Follow [changes wait for the database's standby](../runbooks/api-outage.md#changes-wait-for-the-databases-standby).

## When the first server is lost

1. **Make sure it is really gone, or stop it.** If you can still reach it, run `systemctl stop postgresql` there. If you cannot, turn it off, or take its network away.
2. **On the second server**, look, and then let it take over:

   ```sh
   /opt/apelora/ops/db-standby.sh status
   /opt/apelora/ops/db-standby.sh promote
   ```

   It says how new its newest change is, and asks you to type `promote`. If somebody ran `go-on-alone` on the first server and never ran `require-standby` again, this server lacks what changed since. Then try to save the first server instead.
3. **Wait a few seconds.** Each service stops and starts again on the second server by itself. Its log says `has taken over from`.
4. **Check.** The Console works, **Health** shows the database as healthy, and a change goes through. Now there is no standby.

If PostgreSQL still answers on the first server, `promote` refuses. That is the protection against two servers that both take changes.

## When the lost server comes back

Its data is older than the other server's. Apelora does not use it, even when it runs. Make it the new standby.

1. **On the server that came back:**

   ```sh
   /opt/apelora/ops/db-standby.sh become-standby db-b.example.internal --replace
   ```

   It puts the old data aside, in a directory next to the new one, and copies the other server.
2. **On the server that takes changes:** `/opt/apelora/ops/db-standby.sh require-standby`.
3. **Delete the old data** once the pair works. The script printed the name of its directory.

The two servers have changed places. There is no need to change back.

## Move Apelora to the other server on purpose

For example before you work on the first server.

1. **On the first server:** `/opt/apelora/ops/db-standby.sh status` must say `0 bytes behind`. Then stop it: `systemctl stop postgresql`. It hands over its last changes while it stops.
2. **On the second server:** `/opt/apelora/ops/db-standby.sh promote`. Apelora is away from step 1 until a few seconds after this.
3. **Do your work** on the first server. Then follow [when the lost server comes back](#when-the-lost-server-comes-back).

To install an update of PostgreSQL within one major version, or to restart a server, update the standby first. Changes wait while it restarts. A new major version needs a standby made again from the start.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `PostgreSQL here listens on this server only` | Section 1, step 3 is missing or PostgreSQL was not restarted | Do steps 3 and 6 of section 1 |
| `the name … has no address here` | The other server's name is not in DNS or `/etc/hosts` | Add it on this server |
| `does not let this server copy it`, and `certificate verify failed` above it | The other server's certificate is not from the authority in `/etc/apelora/db-ca.crt`, or names another server | `openssl verify -CAfile /etc/apelora/db-ca.crt server.crt` on the other server |
| `does not let this server copy it`, and `no pg_hba.conf entry` above it | The other server does not expect this one, or its address changed | Run `allow-standby` there again |
| `does not let this server copy it`, and `timeout expired` above it | The firewall | Open TCP 5432 between the two servers |
| `this server was promoted after …: its data is the newer` | The command ran on the wrong server | Run it on the other one |
| The standby is `NOT connected`, and its log says `requested WAL segment … has already been removed` | It was away for too long to catch up | `become-standby … --replace` on it |
| The services log `two database servers take changes: … stop …` | The old first server runs again | Nothing is lost: Apelora uses the server that was promoted last. Make the other one the standby |
| `DATABASE_URL names … which are not a server and its standby` | The two servers hold different databases | Check the two names in `DATABASE_URL`, and `status` on both servers |

PostgreSQL's own log is `/var/log/postgresql/postgresql-17-main.log`.

## Details

**How the services choose.** Each asks every server in `DATABASE_URL` whether it takes changes, at the start and then every five seconds. If two do, the one that was promoted last is the right one. When another server has taken over, the service stops, and systemd starts it again ([ADR 0038](../adr/0038-the-services-follow-the-database-server-that-takes-changes.md)).

**A first server that is cut off does no harm.** It can confirm nothing without its standby. The worker next to it asks the database before every change in Incus, gets no answer, and changes nothing.

**What the script sets.** The role `apelora_standby`, which may only copy the server. A line in `pg_hba.conf` for the other server's address, over TLS. `wal_keep_size = 2GB`, so that a standby can catch up after a restart. `synchronous_standby_names`, with `require-standby`.

**Another way of running PostgreSQL.** The services need only the two names. You can use a managed pair or a failover manager instead of the script, if its replication is synchronous and it makes sure that only one server takes changes.

## Before you rely on it

- **Tried on two lab machines** with Debian 13, PostgreSQL 17, TLS, a control plane and a worker on each, while clients read, created applications and deployed real containers. The standby was stopped, the first machine was cut off from everything but Incus, and PostgreSQL was killed. No confirmed change was lost, and each deployment had exactly one running container.
- **After `promote`,** Apelora worked again within about 3 seconds when only PostgreSQL had stopped, and within 13 to 18 seconds when the whole machine was unreachable. The time you need to notice and decide comes on top.
- **While the standby was stopped,** every read was answered and no change was accepted.
- **Not tried:** physical servers, a database larger than a few megabytes, two servers in different buildings (each change waits for the network between them), Ubuntu, and PostgreSQL 18 with the script.
- **One standby only.** While it is away, nothing can be changed.

## Further reading

- [Run several control planes](several-control-planes.md): the same for the API and the screens.
- [Availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md): what Apelora survives, and how long recovery takes.
- PostgreSQL's documentation on [standby servers](https://www.postgresql.org/docs/17/warm-standby.html).
