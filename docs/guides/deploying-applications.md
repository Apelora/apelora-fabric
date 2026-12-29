# Deploying and updating applications

Publish a version of an application, read its plan, deploy it, update it later, and start, stop or move it. You need the Studio connected to a control plane and a role that may deploy.

You also need a design ([designing in the Studio](studio.md)). The usual role is Application Operator, or a project administrator. See [who may do what](#who-may-do-what).

## Drafts, versions and deployments

| Thing | What it is | Can it change? |
|---|---|---|
| **Draft** | What you edit in the Designer. It saves by itself, on the control plane | Yes |
| **Version** | A numbered copy of the saved draft, made by **Publish**. A deployment always names a version | No |
| **Deployment** | One version applied to the cluster. It is recorded as a revision, with the jobs it queued | No |

Because a deployment names a version, editing the draft never changes what is running.

An application's design badge says **Draft**, **Validated** or **Published**. It adds *· changed* when the draft has changes that no version contains.

When two people edit the same application and one saves over a newer draft, the Studio shows *This draft changed elsewhere*. It offers **Load the newest draft (discard my changes)** or **Keep mine and overwrite**. Nothing is overwritten until you choose.

## Deploy a version

### 1. Publish

1. In the application's **Designer**, choose **Publish version…**. The same action is **Publish…** on the **Overview** tab and **Publish draft…** on the **Versions** tab.
2. Type a label if you want one, and choose **Publish**.

You see *Published version N. It can no longer change; deploy it from Deployments or Versions.*

The control plane refuses only a draft that is broken in its structure. It then says *the draft has problems: …*. Fix the Studio's validation errors before you publish anyway. They mean the application will not work as drawn ([validation messages](studio.md#validation-messages)).

### 2. Check capacity

In the Designer, the header chip says **Capacity: fits on one server**, **fits across servers** or **does not fit**.

1. Choose the chip. A panel compares what the design asks for with what each server has free. It counts vCPU, memory and volumes of the instances that deploy, one per replica, and says how many modules are design-only and left out. The footer under the canvas counts the whole design, design-only modules included. Each module counts only the servers of an architecture it runs on. A module from a container registry (OCI), such as NGINX, runs only on the architecture of the server Apelora connects to, so it counts only those servers. It also lists which servers take new modules.

<p align="center">
  <img src="../screenshots/30-studio-capacity-1440x900.png" alt="The capacity panel open under the header chip Capacity: fits on one server. A line says it counts the 3 instances that deploy, from 3 of 7 modules, the other 4 being design-only. A table compares what they ask for with what is free: vCPU 4 of 8 threads, memory 3 GiB with 13 GiB of 16 GiB free, volumes 10 GiB with 34 GiB free. Below, Servers (2 of 3 take new modules): Server 1 and Server 2 with free memory and threads, Server 3 offline. A note says root disks are not counted and nothing is reserved until you deploy." width="720">
</p>

*The capacity check is advice: nothing is reserved until you deploy. Sample data.*

### 3. Open the deploy dialog

1. Choose **Applications** in the breadcrumb to leave the canvas. On the list, each application has **Deploy…** beside its lifecycle buttons.
2. Choose **Deploy…**. Pick the version.
3. Choose **Review deployment**. The dialog *Deploy version N of …* opens.

You can also deploy without leaving the canvas: in the Designer's header, choose **Application**, then **Deploy…**. The application's page offers it too. Its **Deployments** tab has **Deploy version…**, and its **Versions** tab has a **Deploy** button for each version.

<p align="center">
  <img src="../screenshots/42-studio-applications-1440x900.png" alt="Studio's Applications page: tiles for total, running, needs attention and stopped applications, search and filters, and two application cards, blog (Stopped) and shop (Running). Each card has Open, Deploy… and the buttons Start, Restart, Shut down, Stop and Migrate…, with the ones that do not apply greyed out." width="720">
</p>

*The Applications list. Only the actions that apply right now are enabled. Sample data.*

The dialog shows:

- the project it runs in, which is the Incus project of the application's environment, and how its instances are named: the application, the module and a number.
- the **Sector**, only when there is a choice: the Incus cluster the application runs in. It lists this installation's own cluster and each other one, registered under Servers → Sectors in the Fabric Console, that admits the project ([another Incus cluster as a sector](sectors.md)). The first deployment fixes it; later deployments show it greyed out with *Stays where it was first deployed.* In another sector, volumes, quotas, moving replicas between servers, automatic replica recovery and enforced connections are not available yet.
- **Setup**: the fields asked at deploy time, one row per module and field. They are names, public addresses and the names of secrets. A field appears only when its module deploys and uses it.
- **Secrets**: the passwords and keys the modules need, only when a module needs one. Each is **Set** or **Not set**.
- every module. Those that deploy show their CPU, memory, replicas, volumes and image. A gateway or a network says what it does instead, because it runs nothing itself. The others are marked *Design only:* with the reason.

<p align="center">
  <img src="../screenshots/39-studio-deploy-dialog-1440x900.png" alt="The deploy dialog for version 1 of commerce-stack: it runs in project apelora, then a Setup section with nginx-01 · Server name, nginx-02 · Server name and postgresql-01 · Password secret reference, a Secrets section where db-password for postgresql-01 is Not set with the buttons Generate and Enter a value…, then a list: nginx-01, nginx-02 and postgresql-01 with their CPU, memory and image, gateway-01 with the note that it opens the ports it is cabled to and runs nothing itself, and haproxy-01 and nodejs-01 marked Design only because their class has no runtime." width="720">
</p>

*What will deploy, what is asked now, and what is design only. Sample data.*

Then:

1. Fill in **Setup**.
2. Under **Secrets**, give each secret that is *Not set* a value ([secrets](#secrets)):
   - **Generate** makes a random value that nobody sees. Use it when only modules need the value.
   - **Enter a value…** takes your own. Use it when a person or another program has to know it, as with a database you connect to. Keep your own copy: Apelora never shows it again.
3. Choose **Preview changes**. The plan appears. Nothing has changed in the cluster yet.

### 4. Read the plan

The control plane compares the version with what exists now. Each row shows a module, the instance it becomes, a change and the reason. The changes are listed in [plan changes](#plan-changes).

<p align="center">
  <img src="../screenshots/40-studio-deploy-plan-1440x900.png" alt="The plan in the deploy dialog: a table with the modules nginx-01, nginx-02 and postgresql-01, their instances such as commerce-stack-nginx-01, the change Create and the reason not deployed yet; a collapsed Connections in this design (7); and the buttons Back and Deploy 3 changes." width="720">
</p>

*The plan. Nothing has been changed yet. Sample data.*

Read the rest of the review too:

- **Warnings.** For example *single points of failure: nginx-01 runs as one instance*, or *published to outside clients: …; they open once your network can reach the service addresses*.
- **Connections in this design.** It lists the rule each cable becomes, the address variable each consumer receives, and what is reachable from outside through a gateway ([cables and what they become](studio.md#cables-and-what-they-become)). If the installation does not enforce connections, the text says so.
- **Quota use after this deployment.** It appears when the application's organisation, project or environment has a quota. Over quota, nothing is deployed: *Over quota: nothing is deployed. Remove modules, or ask for a larger quota.*
- **A box to tick for a rebuild.** It says *Stop … while it is rebuilt. Its clients lose service meanwhile; data on volumes is kept.* The deploy button stays disabled until you tick it.
- **Conflicts.** Nothing can be deployed while any **Conflict** row remains.

### 5. Deploy

1. Choose **Deploy N changes**. When the plan changes nothing, the button says **Record version N as deployed**: nothing changes in the cluster, and the version is recorded as the one deployed.

The control plane saves the version as a new revision and queues one job per change. The dialog follows each job. A job shows *queued*, then its status. If it fails, the dialog shows its attempt and error.

For replaced or rebuilt instances, the dialog shows the update: *Updating N instances one at a time: x of y steps done.*

If the request is sent twice, the changes are not queued twice.

### 6. Watch it come up

1. Look at the application on the list. Its status follows what the cluster reports, for example **Starting**, then **Running**. All status values are in [application status](#application-status).
2. Choose **Open**, then the **Designer** tab. The header says *Live · N running*. Each module has a small mark in its title bar. The shape tells you the state, so you do not need to tell the colours apart:
   - green circle: every replica serves.
   - amber triangle: only some do (*Degraded*), or the replicas are not running.
   - red diamond: they run, but all fail their check (*Unhealthy*).
   - grey ring: the module can run and is not deployed.
3. Hover or focus the mark. It lists each replica, the server it runs on and its service address.

The **Monitoring** tab lists every instance with its status, location, health and recent events.

The recent events are what happened to the application: creation, saves, versions, deployments and operations. With permission to read the audit trail (`audit.read`) for the application, they are its audit rows in full, refusals, sessions and details included. Without it, only its own actions that were carried out or failed are listed, without their details.

<p align="center">
  <img src="../screenshots/41-studio-live-status-1440x900.png" alt="The application's Designer after a deployment. The header says Live · 3 running. The two NGINX modules and the PostgreSQL module have a green circle in their title bar; the load balancer, the application and the dashboard module have a dashed border because they are design only." width="720">
</p>

*Green circle: running. Dashed border: design only, so nothing runs for it. The live view never changes the design. Sample data.*

### Open it to your network

A gateway cabled to a module gives that module a public address: a *service address* that stays the same when replicas are replaced. The application's **Overview** tab lists it under **Addresses**, and so does the gateway's **Properties** window. For a web port it is a link.

1. Open the address. When the range of service addresses is inside the uplink's own network, as [the network guide](ovn-networking.md#8-the-uplink-network) recommends, it works from every computer that reaches that network.
2. Point a DNS name at the address, if people should use a name.
3. If nothing answers, look at the module's status on the **Monitoring** tab. If it runs, ask the person who runs the network whether the address needs a route. The **Networks** page of the Fabric Console says which range is in use and whether it does.

When an installation has no range of service addresses, the plan says *not published*, and the application is reachable from inside only.

### Send requests through NGINX

NGINX passes requests to the modules cabled to its output `up`:

- One module or several: requests are shared between them, and between the replicas of each. **Upstream balancing** on the **Configuration** tab chooses how.
- A module that does not answer: after three seconds NGINX asks the next one, and leaves the silent one out for ten seconds.
- No cable: NGINX answers with its own page.
- It listens on the number of every HTTP input it has. To serve another port, add an HTTP input on the **Ports** tab and give it a number.
- **Server name**, **Worker processes**, **Connections per worker**, **Gzip responses**, **Max request body** and **Requests per second per client** take effect at the next deployment. HTTPS, HTTP/2 and the response cache are kept in the design only, so NGINX serves plain HTTP.

### Watch modules with Prometheus and Alertmanager

Prometheus and Alertmanager set themselves up from their cables, at each deployment:

| Cable | What happens |
|---|---|
| A module's `mon` output to Prometheus's `scrape` input | Prometheus reads that module's metrics. The job has the module's name |
| Prometheus's `alerts` output to Alertmanager's `api` input | Prometheus sends its alerts there |
| Alertmanager's `notify` output to a module | Alertmanager posts each alert to that module, on the number of the port the cable ends at |

- Prometheus has one alert rule, `MetricsNotAnswering`. It fires when a cabled module has served no metrics for a minute: the module is down, or its metrics are off.
- To change the rules or add targets, use [an image of your own](#run-an-image-of-your-own) that holds your configuration.
- Alertmanager sends alerts to its `notify` cables only. Without one, it shows them on its own page.
- Both keep their data in a volume.

To open the page of one of these modules from your network, cable a gateway to it ([open it to your network](#open-it-to-your-network)). Each listens on its own number: Prometheus on 9090, Alertmanager on 9093 and Uptime Kuma on 3001. The address in the browser needs the number, for example `http://198.51.100.10:3001`. Prometheus and Alertmanager ask for no password, so open them only to a network you trust. The first person who opens Uptime Kuma makes its account, so open it yourself right after you deploy it.

A program on a Linux module gets no such help: it reads the address of each module it is cabled to from its environment ([cables and what they become](studio.md#cables-and-what-they-become)).

## Update a running application

1. Edit the draft.
2. Publish a new version.
3. Deploy it as above. The plan shows what changes.

| What you changed | What happens |
|---|---|
| CPU or memory | The instance is resized in place (**Resize**). Disk size is separate: grow a volume in the Fabric Console ([volumes](../runbooks/volumes.md)) |
| **Extra packages**, a name added | It is installed while the module runs (**Install packages**) |
| **Extra packages**, a name taken out | Nothing. The package stays, and the plan says so. Remove it in a [terminal as root](terminal-sessions.md#work-as-root) |
| Image or settings of a stateless module | Its replicas are replaced one at a time (**Replace**). See [rolling replacement](#rolling-replacement) |
| Image or settings of a single-instance or stateful module | It is rebuilt in place after you confirm (**Rebuild**). Its clients lose service while it is rebuilt. From `v0.1.0-alpha.27`, a new image is downloaded before that, while the module still runs |
| A module's volumes | Not applied to a running instance. The plan keeps the instance and says so. To apply the change, move the data to a new module |
| More replicas | The extra replicas are created |
| Fewer replicas | Replicas no longer in the design are removed only if you tick the box |
| Connections | Added and removed cables apply to the running instances on the application's network. An instance that was made before connections were enforced stays on the project's network, where the cables do not reach it. The plan names its module |

### Rolling replacement

A rolling replacement runs as one application operation of kind *update*.

1. A new replica starts beside an old one.
2. The new replica must pass its service's health check for a while.
3. The old replica then leaves the service address and is deleted.
4. The next replica follows.

If a new replica does not become healthy in time, the update stops. That replica is deleted. The replicas still on the previous version keep serving. A message says *The update of … stopped: …*.

### Roll back

Deploy an earlier version from the **Versions** tab. It takes the same path as any deployment.

## Start, Restart, Shut down, Stop and Migrate

The buttons are on the Applications list and on the application's page. In the Designer, the header shows the application's status and an **Application** menu with **Deploy…** and the same five actions, so you can run the application while you edit it. The control plane decides which are enabled, from your permissions and what is running. A disabled button says why in its tooltip, for example *already running*, *nothing is running* or *deploy a published version first*. In the **Application** menu the reason is written under the action.

| Button | What it does | Offered when |
|---|---|---|
| **Start** | Starts every instance, providers first | Nothing is running: Stopped, or Degraded or Failed with nothing running |
| **Restart** | Stops in dependency order and starts again, providers first. Clients are interrupted | Something is wrong while some instances run: Degraded or Failed |
| **Shut down** | Asks each instance to shut down and gives it time. What depends on a module stops first. Data is kept | Something is running |
| **Stop** | Powers every instance off at once, in dependency order. Anything held only in memory is lost. Data on disks and volumes is kept. Use it when Shut down does not work | Something is running |
| **Migrate…** | Moves every instance to one server you choose | Running, Degraded, Failed or Stopped |

1. Choose the button. Shut down, Stop and Restart ask you to confirm.
2. If a single-instance or stateful module would lose service, the same dialog says so and asks again (*… and interrupt service*).
3. Confirm. The status changes, for example to **Stopping**, then **Stopped**.

Only one operation runs at a time per application. It is reported finished only when the cluster has confirmed every step. The **Deployments** tab lists past operations. The reasons behind these verbs are in [ADR 0015](../adr/0015-application-lifecycle-verbs.md).

### Migrate

1. Choose **Migrate…** and pick the server to move to. The dialog shows, for each instance, where it runs now and what will happen to it: *Keeps running*, *Stops while it moves*, *Moves (stopped)*, *Already there* or *Cannot move*, with the reason.
2. If instances must stop, tick the box that says so.
3. Choose **Migrate**.

Afterwards all instances share one server. A module's replicas then no longer survive that server's failure separately.

<p align="center">
  <img src="../screenshots/46-studio-migrate-1440x900.png" alt="The Migrate shop dialog: Server to move to node-3; a table of three instances with where each runs now and Stops while it moves; a note that all instances end up on node-3, so replicas share that server; a ticked box saying the three instances will stop while they move and clients lose service meanwhile; Cancel and Migrate." width="720">
</p>

*What would happen to each instance, before anything moves. Sample data.*

## Secrets

A secret is a password or a key that a module needs, such as the first password of a database. It belongs to one application. The design holds only its name.

- The value is encrypted before it is stored. Nobody can read it back, in the Studio or through the API.
- A module gets it as a file that only its own program can read, before it starts for the first time.
- Somebody with a root terminal in the module can read that file.

The Linux container modules (Debian, Ubuntu, Alpine, Rocky Linux, AlmaLinux, Fedora and openSUSE) take any secret of the application. List the names in the setting **Secrets**, for example `db-password`. Each becomes the file `/etc/apelora/secrets/<name>`, which only root can read. A virtual machine cannot have secrets yet.

A service should not run as root only to read its password. Let systemd hand it a copy, which is made at each start and gone when the service stops. This unit runs a program as the user `shop`:

```ini
[Unit]
StartLimitIntervalSec=0

[Service]
User=shop
RuntimeDirectory=shop
RuntimeDirectoryMode=0700
ExecStartPre=+/usr/bin/install -o shop -m 0400 /etc/apelora/secrets/db-password /run/shop/
PassEnvironment=APELORA_SERVICE_POSTGRESQL_01
ExecStart=/usr/bin/python3 /opt/shop/shop.py
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
```

The program reads `/run/shop/db-password`. `PassEnvironment=` hands on the name of the connected database, because a service does not see the module's variables otherwise. `RestartSec=2` and `StartLimitIntervalSec=0` make systemd try again every two seconds until the database answers. Without them it gives up for good after five quick attempts, for example when the whole application starts at once.

To set it up, you need to be [root in the module](terminal-sessions.md#work-as-root):

1. In the application's **Monitoring** tab, choose **Open terminal as root** beside the instance, and make the user and the folder:

   ```sh
   useradd --system shop
   mkdir -p /opt/shop
   ```

2. Choose **Copy a file**, tick **Copy as root**, and copy the program to `/opt/shop/shop.py` and the unit to `/etc/systemd/system/shop.service`.
3. In a terminal as root, start the service, now and at each start of the module:

   ```sh
   systemctl enable --now shop
   systemctl is-active shop
   ```

   The last command answers `active`. If it does not, `journalctl -u shop` says why.

In production, each terminal and each copy needs an approval.

Do not use `LoadCredential=`: in a container on Debian 12 the service starts without the file.

To see an application's secrets, open the application and choose the **Settings** tab. Each secret shows its version, who set it and when.

- **Add a secret…** sets one before the first deployment.
- **Replace…** gives it a new value. Then deploy again: the plan shows the modules that read it, and they get the new value.
- **Remove…** asks for the name. A version that needs the secret cannot be deployed until it is set again. Modules that run keep their copy. A replica that is lost cannot be made again without the secret, so first deploy a version that does not need it.

> **A database keeps its first password.** PostgreSQL reads the secret only when it makes its files. To change the password later, change it inside the database, and replace the secret with the same value.

### Connect to a PostgreSQL module

The module makes one database, named by its **Database name** setting, and the user `postgres` with the secret as password.

1. Draw a cable from the module that uses the database to the **sql** input of the PostgreSQL module.
2. In that module, connect to port 5432 at the address in its variable `APELORA_SERVICE_<PROVIDER>` ([names and addresses](studio.md#names-and-addresses)).
3. Sign in as `postgres`. On a Linux module, name the same secret in its setting **Secrets**: the program reads the password from `/etc/apelora/secrets/db-password`, also when it was generated. The starter *Linux app* is set up like that.

The data is on a volume of its own, 10 GiB unless you change it. Two limits:

- **One replica.** The module has no standby copy yet. If its server fails, the database is down until the server returns, or until its volume is available on another one.
- **The version stays.** A new major version cannot open the files of an older one: the database does not start, its data stays as it was, and deploying the earlier version again brings it back. To move to another version, deploy a second PostgreSQL module and copy the data with PostgreSQL's own tools.

## Run an image of your own

A module can run a container image that you or somebody else made. You name the image in the Studio, and Apelora asks its registry which build that name has now. Every server then runs exactly that build, also when the tag moves later.

**Before you start**

- `v0.1.0-alpha.27` or later. In earlier releases, the module designer has no **Image** tab, and custom modules are design only.
- An image that needs a sign-in needs an account of your organisation at its registry. See [use an image that needs a sign-in](#use-an-image-that-needs-a-sign-in).
- The registry must be one that Apelora may ask. Docker Hub, `ghcr.io` and `quay.io` are, unless your administrator changed the list (`APELORA_IMAGE_REGISTRIES`).
- The image must be built for the processors of your servers: x86-64, ARM64 or both.

> **Run only images you trust.** Nobody at Apelora has looked at them. The program runs in a container without the rights of the server's root user. It reaches other modules through the connections you draw, when the installation enforces connections.

**Make the module**

1. In the Designer, choose **Create module…** in the catalog's **Custom** group. The module designer opens on the **Image** tab.
2. Enter a **Name** for the module.
3. Under **Container image**, enter the image with its tag, such as `ghcr.io/acme/shop:1.4`. Choose **Look up**. You see *Every server runs this build:* with the start of its digest, and the ports and folders the image names.
4. Choose **Add its ports and storage**. The button is there only when the image names some that the module does not have yet.

   <p align="center">
     <img src="../screenshots/50-studio-own-image-1440x900.png" alt="The module designer, New custom module, with the name Shop and the Image tab open. The container image ghcr.io/acme/shop:1.4 is looked up: every server runs this build, sha256:3fa93fa93fa9, for ARM64 and x86-64, and the image listens on 8080 and keeps data in /data. Below are the Command, the variable LOG_LEVEL with the value info, a secret that arrives in /etc/apelora/secrets/admin-password, storage of 10 GiB for /data and the User number 1000." width="720">
   </p>

   *An image looked up and set. Sample data.*

5. Check the rest of the tab. Most images need only some of it:

   | Field | What it does |
   |---|---|
   | **Command** | Runs another command than the image's own. Words are separated by spaces. No shell is used, so quotes, `$` and `&` are refused |
   | **Variables** | Environment variables. Everybody who sees the design sees their values, so never enter a password here. `{field}` puts in the value of a configuration field |
   | **Secrets** | Passwords and keys, each as a file. See the next step |
   | **Storage** | Folders whose files stay when the container is replaced, four at most. A module with storage runs as one copy |
   | **User number** | The number of the user the program runs as, such as `1000` or `1000:1000`. That user owns the storage and the secrets. Empty means root |
   | **It can run as several copies** | Allows more than one replica. A copy that is lost is started again on another server |

6. If the program needs a password, open the **Configuration** tab and add a field of the type *secret*. Back on the **Image** tab you see the file it arrives in, such as `/etc/apelora/secrets/admin-password`. If the program reads the file's path from a variable, enter that variable's name, such as `ADMIN_PASSWORD_FILE`.
7. On the **Ports** tab, check the number beside each input. It is the port the program listens on. Without a number, the usual port of its protocol is used, such as 80 for *http*.
8. Choose **Create module**. The module is in the **Custom** group of the catalog.
9. Place it, connect it, publish and deploy as [above](#deploy-a-version).

### Take a newer image

A tag that moves changes nothing here. You decide when a newer build runs.

Apelora tells you when the tag of an image has a newer build:

- **For what is deployed**, Apelora asks the registry once a day. The list of applications says *Newer image*. The application's page names the image under **Images**. Administrators also get the alert [*An image has a newer build*](../runbooks/alerts.md#an-image-has-a-newer-build).
- **For the design you have open**, the Studio asks when you open a module's Properties, and in the deploy dialog.

It does not tell you about a newer tag, such as 1.5 after 1.4.

1. Double-click the module to open its Properties. Beside **Build** you see *Newest of 1.4*, or *A newer 1.4 is available*.
2. Choose **Use it** to take the newer build. For another tag, right-click the module instead and choose **Edit module class…**. Enter the tag, choose **Look up**, then **Save changes**. Either way, the modules of this class in the open design follow.
3. Publish and deploy. Copies are replaced one at a time. A module that runs as one instance is rebuilt after you confirm. The image is downloaded first, and the module is down only while it is replaced ([update a running application](#update-a-running-application)). Its storage is kept.

The deploy dialog also says when a newer build is available, and still deploys the build of the version you chose.

If you see no **Build** line, the Studio is not connected to Apelora, the image was entered by its digest, or the module is a copy of a catalog module that still runs the catalog's image. *Not checked* is followed by the reason, such as a registry that does not answer.

Other designs keep the image they were saved with. Open such a design, open the module's Properties, and choose **Use the one in my catalog** to take the newer one.

> **Security fixes do not arrive by themselves.** Apelora tells you about a newer build, and runs it only after you take it and deploy. A fix that its maker publishes under another tag is not reported: follow the maker's news too.

### Use an image that needs a sign-in

Your organisation keeps one account for each registry. Apelora uses it to look images up, and Incus uses it to download them. People who design and deploy never see the password.

**Before you start**

- You need the role Organization Owner in the organisation, or another role with the permission `registry.manage`.
- Make an access token at the registry, and use it in place of your own password. Let it read images only, and only those that your designers may use. Everybody who designs or deploys in the organisation can use every image the account can read.
- Know where the password is kept. Apelora encrypts it. Incus keeps it readable on your servers for as long as it keeps an image that was downloaded with it, which is about ten days after the last use. Incus can also write it to its log. Whoever is an administrator on a server can read both. If that is not acceptable, fetch the images through [a mirror of your own](hardening-apelora.md#11-images-and-outbound-traffic) that signs in at the registry.
- Choose a token that lasts for months. When it ends, running modules go on, but nothing new can be deployed from that registry until you replace it.

**Add the account**

1. In the Fabric Console, open **Organizations** under **Identity & Access**, and open your organisation.
2. Beside **Registry accounts**, choose **Add account…**.
3. Choose the **Registry**. Enter the **User name** and the **Password or access token**.
4. Choose **Add account**. Apelora signs in at the registry first, and saves the account only when that works. You see *Signed in to … as …. The account is saved.* If you see *saved, but not checked* instead, the registry asked for no sign-in. Then look up one of its private images in the Studio to be sure.

Now the **Look up** button in the Studio finds the registry's private images. Deploying needs nothing more.

To change the password, choose **Replace…** beside the account. **Remove…** deletes it: what runs goes on, but its images cannot be deployed again, and a copy that is lost is not started again on another server. After you replace or remove an account, withdraw the old token at the registry, because Incus can still have it.

## Archive, restore and clean up

- **Archive.** **Archive application…** is on the application's **Settings** tab. It hides the application from the list. Its drafts and versions are kept. A running application is refused with *stop the application before archiving it*: shut it down or stop it first.
- **Find and restore.** **Show archived** on the list finds an archived application. **Restore application** brings it back.
- **Instances.** Archiving does not delete instances. They stay, stopped. To remove some of them, publish a version without those modules. Deploy it with *Also delete the instances no longer in the design* ticked. The Studio deploys only a version with at least one deployable module, so it cannot remove the last one this way.
- **Volumes outlive their instances.** Removing a module or its instances keeps its volumes, so data is never deleted by accident. Delete volumes in the Fabric Console, with the name typed ([volumes](../runbooks/volumes.md)).

## Which modules deploy

Every catalog module can be designed and cabled. Only modules whose class has a *runtime* are deployed. A runtime is an image and how to run it on Incus. The ones in the catalog were tested on a cluster. The other modules are **design only**.

- In the Studio, a design-only module has a dashed border, in the catalog and on the canvas. Its **General** tab says so too. **Ready to deploy** at the top of the catalog leaves the design-only modules out.
- The deploy dialog says which, per module: *Design only: … is design-only: its class has no runtime*.
- A component is always design only. A custom module deploys once it has an image ([run an image of your own](#run-an-image-of-your-own)).
- A design-only module is skipped. It gets no instance, and cables to it do not apply.

The [module catalog](../architecture/CATALOG.md) lists every module and which ones deploy today. Even for a deployable module, check its **Configuration** tab. Settings marked *Kept in the design* do not reach what runs yet.

## If it goes wrong

| What you see | Why | What to do |
|---|---|---|
| **Deploy…** greyed out: *Deploying needs a control plane* | The Studio is not connected | Choose the chip in the header and sign in ([signing in](signing-in.md)) |
| *Nothing is published yet…* | Only a draft exists | Publish a version from the Designer |
| *This application is archived…* | It was archived | Restore it on its Settings tab |
| *The Apelora control plane is not reachable, so this design stays design-only.* | The API is down | [The control plane or the worker is down](../runbooks/api-outage.md) |
| *Design only* for every module | None of them has a runtime yet | Use deployable modules ([module catalog](../architecture/CATALOG.md)) |
| *Set the secret … first: …* | A module needs a secret that has no value | Under **Secrets** in the dialog, choose **Generate** or **Enter a value…** |
| *Apelora does not look images up in this registry…* | The registry is not on this installation's list. The message names the ones that are | Enter the image with its digest (`name@sha256:…`), or ask an administrator to add the registry to `APELORA_IMAGE_REGISTRIES` |
| *The registry has no image with this name and tag that Apelora may read…* | The name or the tag is misspelt, or the image needs a sign-in | Check the spelling. For an image that needs a sign-in, add an [account for the registry](#use-an-image-that-needs-a-sign-in) |
| *The registry refuses your organization's account…* | The password is wrong or has ended, or the account may not read this image | Check the account at the registry. Then choose **Replace…** beside it in the Fabric Console |
| *the registry wants a sign-in, or refuses the account it was given…* in a job | The same, found when Incus asked for the image | The same. Then deploy again |
| *This image is not built for x86-64 or ARM64 Linux…* | No server can run it | Use a build for one of them |
| *The update of … stopped: the new image of … cannot be had, and the instance keeps running as it is…* | Incus could not download the image: the registry does not answer, or the image is gone from it | The module runs as before. Check the image with **Look up**, then deploy again |
| *extra packages of … cannot be downloaded: Internet access is None…* in the plan | The module may not reach the distribution's servers | Set **Internet access** to **Web and DNS** on its General tab, publish and deploy again |
| A job fails with lines from `apt-get`, `dnf`, `apk` or `zypper` | A name does not exist in that distribution, or its servers did not answer | The module runs, without the new packages. Correct the name or the access, then deploy again |
| A module of your own image stops right after it starts | The program ended, often because it cannot write to its storage or misses a variable | Read its console log. Check **User number**, **Variables** and **Command** on the **Image** tab |
| *This installation cannot keep secrets yet…* | The control plane has no key file for secrets | An administrator makes it ([hardening guide, section 2.4](hardening-apelora.md#24-the-key-for-the-secrets-of-applications)) |
| A **Conflict** row | An instance with that name exists, and this application did not create it | Rename the module, or create the application under another name |
| *Over quota: nothing is deployed.* | The organisation, project or environment quota is used up | Remove modules or replicas, or ask for a larger quota ([tenancy and quotas](../runbooks/tenancy-quotas.md)) |
| Jobs stay *queued* | No worker is running | Check Health in the Fabric Console ([the control plane or the worker is down](../runbooks/api-outage.md)) |
| A job fails, or keeps retrying | Incus refused or failed the change | Read its error in the dialog. See [troubleshooting](../runbooks/troubleshooting.md) |
| The deploy identity cannot see its project | The project, or the certificate's restriction, is wrong | [Deploy identity](../runbooks/deploy-identity.md) |
| `409 project_mismatch`: *… belongs to a different environment …* or *… has no environment and was never deployed in …* | The application belongs to another environment's Incus project. One without an environment goes only where it is already deployed, or into a configured project that no environment owns | Deploy into its own environment's project, or ask an administrator to move it into an environment |
| *sector … does not admit project …* | The chosen sector does not accept this environment | An infrastructure administrator adds the project under Servers → Sectors (*Projects…*) |
| *sector … has no project … its identity may use* | The other cluster's administrator has not created the project, or not given Apelora's certificate access to it | Create it there as a restricted project and add it to the certificate's project list ([deploy identity](../runbooks/deploy-identity.md)) |
| *The update of … stopped: …* | A new replica did not become healthy | The old replicas still serve. Fix the cause and deploy again ([a replica fails its health check](../runbooks/replica-unhealthy.md)) |
| Status **Degraded** | A replica is down or failing its check | [A replica fails its health check](../runbooks/replica-unhealthy.md) |
| *Traffic stuck: a server is unreachable* in the Designer | A server is offline, and the cluster refuses network changes until it returns | [A server fails](../runbooks/member-failure.md) |
| Modules cannot reach each other | A cable is missing, or the enforced rule is not what you expect | Check *Connections in this design*. See [network incidents](../runbooks/network-incident.md) |
| *stop the application before archiving it* | It is still running | Shut it down or stop it, then archive |

## Details

### Who may do what

The server decides. A button you may not use is greyed out, and its tooltip says why.

| Action | Permission | Built-in roles that hold it |
|---|---|---|
| Create an application, edit its draft, publish | `application.create`, `application.design` | Application Designer, Project Administrator, Organization Owner |
| Preview a plan | `application.design` or `application.deploy` | Both of the above, and Application Operator |
| Deploy | `application.deploy` | Application Operator, Project Administrator, Organization Owner |
| Start, Restart, Shut down, Stop, Migrate | `application.operate` | Application Operator, Project Administrator, Organization Owner |
| Set, replace, generate and remove the application's secrets | `application.secret.manage` | Application Operator, Project Administrator, Organization Owner |
| Set and remove the organisation's accounts at registries | `registry.manage` | Organization Owner |
| Archive and restore | `application.delete` | Project Administrator, Organization Owner |

Roles and scopes are explained in [access, roles and security](../architecture/ACCESS-AND-ROLES.md).

### Plan changes

| Change | Meaning |
|---|---|
| **Create** | The instance does not exist yet and will be created |
| **Keep** | It exists as designed and is left as it is |
| **Keep · outdated** | It exists, but differs from the design in something deploying does not change: its volumes. A warning says so |
| **Resize** | Its CPU or memory limits differ. They are changed in place, without stopping it |
| **Install packages** | The design lists packages that the running instance does not have yet. They are installed in place ([extra packages](studio.md#extra-packages)) |
| **Replace** | A stateless replica runs another image, or other settings or secrets. A new replica starts beside it, and the old one is removed once the new one is healthy |
| **Update and restart** | A single-instance or stateful module runs with other settings or secrets. It is stopped, given the design's, and started again. Everything on its disk and volumes is kept. An instance whose creation stopped halfway is shown like this too: it is given its missing volumes or secrets, then started |
| **Rebuild** | A single-instance or stateful module runs another image. It is stopped, rebuilt from the design's image, and started again. Its name, server, address and volumes are kept. Everything else on its disk is replaced, also programs and files that people put there. |
| **Left running** / **Remove** | The instance is no longer in the design. It is left running unless you tick *Also delete the instances no longer in the design* |
| **Conflict** | The name is taken by an instance this application did not create. Nothing can be deployed while any conflict remains |

### Application status

| Status | Meaning |
|---|---|
| **Not deployed** | Designed, never deployed |
| **Starting**, **Stopping**, **Updating**, **Migrating** | An operation is in progress |
| **Running** | Every instance is running and healthy |
| **Degraded** | Some instances are not running, or are failing their health check |
| **Stopped** | Instances exist, and none is running |
| **Failed** | The last start, stop or restart failed, and nothing has fixed it since |
| **Unknown** | The control plane cannot observe the cluster right now. Nothing can be started or stopped until it can |

## Before you rely on it

- These have been run against a real test cluster: deploying, rolling replacement of stateless replicas, rebuilding a module with storage, resizing a running container, and Start, Stop and Shut down.
- This has been run only against a simulated cluster: a rolling update that stops on a failing replica.
- An image of your own has been run on a real test cluster: looked up, deployed with storage as an ordinary user, reached on its own port, and replaced by a newer image with its data kept. One image from one public registry was used. Try yours on a test application first.
- Resizing a virtual machine has not been tried.
- NGINX, Valkey, Memcached, NATS, PostgreSQL, Prometheus, Alertmanager, Blackbox exporter, Uptime Kuma, the name resolver and every Linux system have been used in one application on a real test cluster, over their cables and through their public addresses.
- Extra packages have been added to running modules of every Linux system in the catalog, and to a virtual machine, on a real test cluster. Installing them again after a rebuild has been run only against a simulated cluster.
- The Migrate dialog and its dry run have been tried only against a simulated cluster. The migrations themselves were run on a real one. Try a migration on a test application before you rely on it, especially for virtual machines.
- The capacity check is advice. Incus reserves nothing for limits, and root disks are not counted.
