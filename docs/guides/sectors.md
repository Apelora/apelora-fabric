# Another Incus cluster as a sector

For infrastructure administrators: let one Apelora installation deploy applications into a second Incus cluster, for example in another room or another data centre. You prepare a project and a client certificate on the other cluster, give the certificate to Apelora, register the cluster as a **sector**, admit the projects that may deploy there, and deploy.

The Incus cluster Apelora was installed against is the **home sector**. Every other cluster you register is a sector of its own. An application stays in the sector of its first deployment.

## Before you start

- A working installation ([install Apelora](installing-apelora.md)).
- In the Fabric Console, a role that may manage the cluster (`cluster.manage`), such as Fabric Administrator.
- A root shell on a member of the other cluster, which runs Incus on Debian 13 as in [install Incus](install-incus.md). A single standalone Incus server works too.
- A root shell on the Apelora host.
- The Apelora host reaches the other cluster's Incus API on TCP 8443.
- The name of the Incus project your application's environment deploys into at home, for example `apelora`. The project must have **the same name** in the other cluster. **Identity & Access → Tenancy & quotas** shows each environment's project.

## What works in a sector

An application in a sector is created, started, stopped, restarted and removed there, with the sector's own certificate. The following are **not available in a sector yet**. The plan says so, or the request is refused before anything changes:

| Not available | What happens |
|---|---|
| Volumes | A design with volumes is refused |
| Quotas | An environment with a quota is refused |
| Migrate, moving between sectors | Refused. The sector is fixed by the first deployment |
| Replica supervision, recovery after a server fails, evacuation | Only on the home sector. A lost replica in a sector is not replaced |
| Enforced connections, service addresses, published ports | Not created. The plan says so when the design has connections or published ports |
| Terminal sessions | Not available for instances in a sector |

Use a sector for applications that need none of these.

## 1. Prepare the other cluster

Run these steps as root on a member of the other cluster.

1. **Set the values.** `PROJECT` is the project's name at home. `POOL` and `NETWORK` are a storage pool and a managed network of this cluster:

   ```sh
   PROJECT=apelora
   POOL=local
   NETWORK=incusbr0
   ```

2. **Create the restricted project** and give its default profile a root disk and a network card:

   ```sh
   incus project create "$PROJECT" -c restricted=true -c features.images=false -c features.profiles=true
   incus profile device add default root disk path=/ pool="$POOL" --project "$PROJECT"
   incus profile device add default eth0 nic name=eth0 network="$NETWORK" --project "$PROJECT"
   incus project get "$PROJECT" restricted
   ```

   Good: `Project apelora created`, `Device root added to default`, `Device eth0 added to default`, then `true`. Apelora deploys only into restricted projects. [The project and identities](apelora-project.md#1-create-the-project) explains each setting.

3. **Make a client certificate for Apelora,** in a directory only root can read. It is the same kind as the deploy identity at home:

   ```sh
   DIR=/root/apelora-sector
   install -d -m 0700 "$DIR"
   openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$DIR/client.key"
   openssl req -new -x509 -key "$DIR/client.key" -subj "/CN=apelora-sector" -days 90 -out "$DIR/client.crt" \
     -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n')
   chmod 0600 "$DIR/client.key"
   openssl x509 -in "$DIR/client.crt" -noout -text | grep -E 'Version|Client Authentication'
   ```

   Good: `Version: 3 (0x2)` and `TLS Web Client Authentication`.

4. **Trust the certificate, restricted to the project:**

   ```sh
   incus config trust add-certificate "$DIR/client.crt" --name apelora-sector --restricted --projects "$PROJECT"
   incus config trust list -c ntrp
   ```

   Good: a row `apelora-sector`, `client`, `YES`, with your project. To admit more projects later, add them to this certificate's project list ([the deploy identity cannot see its project](../runbooks/deploy-identity.md) shows how to add one and keep the others).

5. **Copy this cluster's certificate** next to the client certificate, and read the name inside it. On a cluster it is `/var/lib/incus/cluster.crt`; on a standalone server, `/var/lib/incus/server.crt`:

   ```sh
   CRT=/var/lib/incus/cluster.crt
   [ -f "$CRT" ] || CRT=/var/lib/incus/server.crt
   cp "$CRT" "$DIR/server.crt"
   openssl x509 -in "$DIR/server.crt" -noout -text | grep -o 'DNS:[^,]*' | head -1
   ```

   Good: a name such as `DNS:site-b-1`. The part after `DNS:` is `TLS_NAME` in the next section.

6. **Note this cluster's API address,** for example `https://10.20.0.11:8443`. Any member's address works.

## 2. Give the certificate to Apelora

Run these steps as root on the Apelora host.

1. **Copy the three files** from the other cluster's member to `/root/apelora-sector/` on the Apelora host (for example with `scp`), then put them where the services read them:

   ```sh
   CREDENTIALS=DC2
   install -o root -g apelora -m 0640 /root/apelora-sector/client.crt "/etc/apelora/sector-$CREDENTIALS.crt"
   install -o root -g apelora -m 0640 /root/apelora-sector/client.key "/etc/apelora/sector-$CREDENTIALS.key"
   install -o root -g apelora -m 0640 /root/apelora-sector/server.crt "/etc/apelora/sector-$CREDENTIALS-server.crt"
   ls -l /etc/apelora/sector-*
   ```

   `CREDENTIALS` is a name of your choice for this certificate: capital letters, digits and `_`, at most 40. Good: three files, `-rw-r----- root apelora`. Delete the copies in `/root/apelora-sector` afterwards (`shred -u` the key), and on the other cluster's member too.

2. **Add the settings** to `/etc/apelora/apelora.env`, which both services read. Set `TLS_NAME` to the name from step 1.5:

   ```sh
   TLS_NAME=site-b-1
   cat >>/etc/apelora/apelora.env <<EOF
   APELORA_SECTOR_${CREDENTIALS}_CLIENT_CERT=/etc/apelora/sector-$CREDENTIALS.crt
   APELORA_SECTOR_${CREDENTIALS}_CLIENT_KEY=/etc/apelora/sector-$CREDENTIALS.key
   APELORA_SECTOR_${CREDENTIALS}_SERVER_CERT=/etc/apelora/sector-$CREDENTIALS-server.crt
   APELORA_SECTOR_${CREDENTIALS}_TLS_SERVER_NAME=$TLS_NAME
   EOF
   grep -c "^APELORA_SECTOR_${CREDENTIALS}_" /etc/apelora/apelora.env
   ```

   Good: `4`. Apelora checks the other cluster's certificate the same way it checks the home cluster's: it pins that exact certificate. To trust the cluster through your certificate authority instead, see [certificates and names](certificates-and-names.md#incus-trusted-by-authority) (`APELORA_SECTOR_<CREDENTIALS>_TRUST=ca`).

3. **Restart the control plane, then the worker,** so that they read the new settings:

   ```sh
   systemctl restart apelora-control-plane
   systemctl restart apelora-deployment-worker
   systemctl is-active apelora-control-plane apelora-deployment-worker
   ```

   Good: `active` twice.

## 3. Register the sector

1. **Open Servers → Sectors** in the Fabric Console. The home sector is listed first, marked **home**.
2. **Choose Register a sector…** and fill in:
   - **Sector**: a name of lowercase letters, digits and `-`, for example `dc2-a`. It must differ from the home sector's name (`APELORA_SECTOR`, `default` unless you set it).
   - **Site**: the data centre it is in, for example `dc2`.
   - **Incus address**: the address from step 1.6.
   - **Credentials name**: `CREDENTIALS` from section 2, for example `DC2`.

   The dialog lists the variables that must name the certificate's files. They are the ones you set in section 2.
3. **Choose Register.** The sector appears in the list. Good: **State** says **Connected**, with its members and Incus release. If it says **Identity missing** or **Unreachable**, see [if something goes wrong](#if-something-goes-wrong).

## 4. Admit the projects

A sector accepts deployments only for the projects you admit.

1. **Choose Projects…** on the sector's row.
2. **Type the project names,** separated by commas, for example `apelora`. Choose **Save**.
3. **Check the project's state** in the **Projects** column. Good: a green mark beside the project. A project marked not ready shows why underneath, for example that the sector has no such project for its certificate (go back to section 1).

## 5. Deploy into the sector

1. **Open the application in the Studio** and start a deployment as usual ([deploying and updating applications](deploying-applications.md)).
2. **Choose the sector** in the deploy dialog's **Sector** list. The list appears only when there is a choice: the home sector and each sector that admits the application's project.
3. **Review and deploy** as usual. Good: the jobs succeed and the application is **Running**. **Workloads → Applications** in the Console names its sector.
4. **Check on the other cluster,** on any of its members:

   ```sh
   incus list --project apelora
   ```

   Good: the application's instances, `RUNNING`.

Later deployments of the same application go to the same sector. The Studio shows the choice greyed out with *Stays where it was first deployed.*

Through the API, add `"sector": "<name>"` to the plan and deploy requests ([automating with the API](api.md)).

## Stop using a sector

1. Remove every application that lives in the sector.
2. On **Servers → Sectors**, choose **Forget…** on its row, type its name and choose **Forget sector**. Apelora stops reading the cluster. Nothing changes in it, and its instances keep running. Forgetting is refused while an application lives in the sector.
3. Remove the sector's lines from `/etc/apelora/apelora.env`, delete its files under `/etc/apelora`, restart both services, and remove the certificate from the other cluster's trust list (`incus config trust remove <fingerprint>`).

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| **Identity missing**, and the row names a variable | A `APELORA_SECTOR_<CREDENTIALS>_…` variable is not set, or its file cannot be read by the `apelora` account | Check the four lines of section 2 and the files' owner and mode. Restart both services |
| **Unreachable** with a certificate error, such as *NotValidForName* | The name in the sector's certificate is not `APELORA_SECTOR_<CREDENTIALS>_TLS_SERVER_NAME` | Read the name again (step 1.5) and correct the setting. Restart both services |
| **Unreachable** with *not authorized* or `403` | The other cluster does not trust the client certificate | Repeat step 1.4 |
| **Unreachable** without a certificate error | The Apelora host cannot reach port 8443 of that address | Check the address and the firewalls between the two sites |
| The project is not ready: *sector … has no project … its identity may use* | The project does not exist there, or the certificate is not restricted to it | Create it (step 1.2) and add it to the certificate's projects (step 1.4) |
| The project is not ready: *project … in sector … is not restricted* | The project exists but is not restricted | `incus project set <project> restricted=true` on the other cluster |
| Deploying is refused: *sector … does not admit project …* (`403 sector_not_admitted`) | The project is not admitted | Section 4 |
| Deploying is refused: *nothing was saved: a quota bounds this environment …* | Quotas are counted on the home sector only | Deploy to the home sector, or remove the environment's quota |
| Deploying is refused: *nothing was saved: … lives in …; moving an application to another sector is not built yet* (`409 sector_mismatch`) | The application was first deployed in another sector | Deploy to the sector it lives in |
| **Forget…** is refused (`409 sector_in_use`) | An application still lives in the sector | Remove it first |

## Details

| What | Value |
|---|---|
| Settings per sector | `APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT`, `_CLIENT_KEY`, `_SERVER_CERT`, `_TLS_SERVER_NAME`, `_TRUST` ([settings](../architecture/SETTINGS.md#sectors-and-place)). Read by both services. The files are read each time the sector is checked or a job runs there, and never stored |
| The home sector's name and site | `APELORA_SECTOR`, `APELORA_SITE` |
| Permissions | Seeing sectors: `cluster.view`. Registering, admitting projects, forgetting: `cluster.manage`. Deploying into one: `application.deploy` on the application |
| API | `GET /api/v1/sectors`, `POST /api/v1/sectors`, `PATCH /api/v1/sectors/{name}` (admitted projects), `DELETE /api/v1/sectors/{name}`, `GET /api/v1/applications/{name}/sectors` (the choices) |
| Audit | `sector.add` (registered), `sector.update` (admitted projects changed), `sector.remove` (forgotten) |
| Warning | A sector that has grown past 50 members shows a warning: a sector is meant to be one cluster of moderate size |

## Before you rely on it

- Deploying into a sector has been tried on a test setup: a standalone Incus 7.7 server in its own virtual machine, registered as a sector of a control plane whose home was a four-server test cluster. An NGINX container was planned, deployed, answered, stopped and removed there, and a deployment asking for the home sector was refused.
- A sector that is a cluster of several servers has not been tried. Nor have sectors in another data centre, over a wide-area network.
- The project and certificate steps of section 1 are those of the test setup, written out by hand. Trusting a sector through a certificate authority has been tried only in tests.

## Further reading

- [ADR 0018](../adr/0018-deploying-into-a-sector.md): deploying an application into a registered sector.
- [ADR 0008](../adr/0008-sectors.md): sectors.
- [Global fabric](../architecture/GLOBAL-FABRIC.md): sites and regions, what is planned.
