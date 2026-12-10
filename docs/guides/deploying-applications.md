# Deploying and updating applications

This page is for people who deploy and run applications from Apelora Studio: publishing a version, reading the plan, deploying it, updating it later, and starting, stopping and moving it. You need the Studio connected to a control plane, a design ([designing in the Studio](studio.md)), and a role that may deploy and operate the application (Application Operator, or a project administrator).

## Drafts, versions and deployments

| Thing | What it is | Can it change? |
|---|---|---|
| **Draft** | What you edit in the Designer. It saves by itself, on the control plane | Yes |
| **Version** | A numbered copy of the saved draft, made by **Publish**. Deployments always name a version | No |
| **Deployment** | One version applied to the cluster, recorded as a revision with the jobs it queued | No |

Because a deployment names a version, editing the draft never changes what is running. The design badge on an application says **Draft**, **Validated** or **Published**, and *· changed* when the draft has changes that no version contains.

Two people editing the same application: when one saves over a newer draft, the Studio shows *This draft changed elsewhere* with **Load the newest draft (discard my changes)** or **Keep mine and overwrite**. Nothing is overwritten until you choose.

## Who may do what

| Action | Permission | Built-in roles that hold it |
|---|---|---|
| Create an application, edit its draft, publish | `application.create`, `application.design` | Application Designer, Project Administrator, Organization Owner |
| Preview a plan | `application.design` or `application.deploy` | Both of the above, Application Operator |
| Deploy | `application.deploy` | Application Operator, Project Administrator, Organization Owner |
| Start, Restart, Shut down, Stop, Migrate | `application.operate` | Application Operator, Project Administrator, Organization Owner |
| Archive and restore | `application.delete` | Project Administrator, Organization Owner |

The server decides. A button you may not use is greyed out and its tooltip says why. Roles and scopes are explained in [access, roles and security](../architecture/ACCESS-AND-ROLES.md).

## Deploy a version

### 1. Publish

In the application's **Designer**, choose **Publish version…** (or **Publish…** on its **Overview** tab, **Publish draft…** on its **Versions** tab). Give an optional label and choose **Publish**.

Expected: *Published version N. It can no longer change; deploy it from Deployments or Versions.* The control plane refuses only a draft that is structurally broken (*the draft has problems: …*). Fix the Studio's validation errors before you publish anyway: they mean the application will not work as drawn ([validation messages](studio.md#validation-messages)).

### 2. Check capacity

In the Designer the header chip says **Capacity: fits on one server**, **fits across servers** or **does not fit**. Choose it for what the design asks for (vCPU, memory, volumes, replicas counted) next to what each server has free, and which servers take new modules.

<p align="center">
  <img src="../screenshots/30-studio-capacity-1440x900.png" alt="The capacity panel open under the header chip Capacity: fits on one server. A table compares what the design asks for with what is free: vCPU 2 of 8 threads, memory 1 GiB with 13 GiB of 16 GiB free, volumes none with 34 GiB free. Below, Servers (2 of 3 take new modules): Server 1 and Server 2 with free memory and threads, Server 3 offline. A note says root disks and design-only modules are not counted and nothing is reserved until you deploy." width="720">
</p>

*The capacity check is advice: nothing is reserved until you deploy. Sample data.*

### 3. Open Deploy…

Leave the canvas through **Applications** in the breadcrumb. On the list, each application has **Deploy…** beside its lifecycle buttons. (The application's **Deployments** tab has **Deploy version…**, and its **Versions** tab a **Deploy** button per version.) Pick the version and choose **Review deployment**.

<p align="center">
  <img src="../screenshots/42-studio-applications-1440x900.png" alt="Studio's Applications page: tiles for total, running, needs attention and stopped applications, search and filters, and two application cards, blog (Stopped) and shop (Running). Each card has Open, Deploy… and the buttons Start, Restart, Shut down, Stop and Migrate…, with the ones that do not apply greyed out." width="720">
</p>

*The Applications list. Only the actions that apply right now are enabled. Sample data.*

The dialog *Deploy version N of …* shows:

- the **Application name** and the **Project** (the Incus project of the application's environment). Instances are named `<application>-<module>`;
- **Setup**: the fields asked at deploy time (names, public addresses, secret references), one row per module and field. A secret field takes a reference name; the secret itself is not stored;
- every module: those that deploy with their CPU, memory, replicas, volumes and image, and those listed *Design only:* with the reason.

<p align="center">
  <img src="../screenshots/39-studio-deploy-dialog-1440x900.png" alt="The deploy dialog for version 1 of commerce-stack: application name, project apelora, a Setup section with fields such as nginx-01 · Server name and nginx-01 · Certificate secret reference, then a list: nginx-01 and nginx-02 with 1 CPU and 512 MiB and their image, and gateway-01 and other modules marked Design only because their class has no runtime." width="720">
</p>

*What will deploy, what is asked now, and what is design only. Sample data.*

Choose **Preview changes**. Nothing has changed yet.

### 4. Read the plan

The control plane compares the version with what exists now. Each row is a module, the instance it becomes, a change and why:

| Change | Meaning |
|---|---|
| **Create** | The instance does not exist yet and will be created |
| **Keep** | It exists as designed and is left as it is |
| **Keep · outdated** | It exists, but differs from the design in something deploying does not change (its volumes); a warning says so |
| **Resize** | Its CPU or memory limits differ: they are changed in place, without stopping it |
| **Replace** | A stateless replica runs another image or other settings: a new replica is started beside it and the old one removed once the new one is healthy |
| **Rebuild** | A single-instance or stateful module runs another image or other settings: it is stopped, rebuilt with the design's image and settings, and started again. Its name, server, address and volumes are kept |
| **Left running** / **Remove** | The instance is no longer in the design. It is left running unless you tick *Also delete the instances no longer in the design* |
| **Conflict** | The name is taken by an instance this application did not create. Nothing can be deployed while any conflict remains |

<p align="center">
  <img src="../screenshots/40-studio-deploy-plan-1440x900.png" alt="The plan in the deploy dialog: a table with the modules nginx-01 and nginx-02, their instances commerce-stack-nginx-01 and commerce-stack-nginx-02, the change Create and the reason not deployed yet; a collapsed Connections in this design (6); and the buttons Back and Deploy 2 changes." width="720">
</p>

*The plan. Nothing has been changed yet. Sample data.*

Read the rest of the review too:

- **Warnings**, for example *single points of failure: nginx-01 runs as one instance*, or *published to outside clients: …; the network outside must route the service addresses to the application's network*.
- **Connections in this design** lists the rule each cable becomes, the `APELORA_SERVICE_…` variable each consumer receives, and what is reachable from outside through a gateway ([cables and what they become](studio.md#cables-and-what-they-become)). If the installation does not enforce connections, the text says so.
- **Quota use after this deployment**, when the application's organisation, project or environment has a quota. Over quota, nothing is deployed: *Over quota: nothing is deployed. Remove modules, or ask for a larger quota.*
- For a **Rebuild**, a tick box: *Stop … while it is rebuilt. Its clients lose service meanwhile; data on volumes is kept.* Deploy stays disabled until you tick it.

### 5. Deploy

Choose **Deploy N changes** (or **Save revision (no changes)** when the plan changes nothing). The control plane saves the version as a new revision and queues one job per change. The request carries an idempotency key, so a retried request does not queue the changes twice. The dialog follows each job (*queued*, then its status, with the attempt and error if one fails) and, for replaced or rebuilt instances, the update: *Updating N instances one at a time: x of y steps done.*

### 6. Watch it come up

The application's status on the list follows what the cluster reports:

| Status | Meaning |
|---|---|
| **Not deployed** | Designed, never deployed |
| **Starting**, **Stopping**, **Updating**, **Migrating** | An operation is in progress |
| **Running** | Every instance is running and healthy |
| **Degraded** | Some instances are not running or are failing their health check |
| **Stopped** | Instances exist, none is running |
| **Failed** | The last start, stop or restart failed and nothing has fixed it since |
| **Unknown** | The control plane cannot observe the cluster right now; nothing can be started or stopped until it can |

Open the application and its **Designer**: the header says *Live · N running*, and each module has a dot: green when every replica serves, amber when only some do (*Degraded*), red when they run but all fail their check (*Unhealthy*), grey when it is not deployed. Hover or focus a dot for each replica, the server it runs on and its service address. The **Monitoring** tab lists every instance with its status, location and health, and recent events.

<p align="center">
  <img src="../screenshots/41-studio-live-status-1440x900.png" alt="The application's Designer after a deployment. The header says Live · 2 running. The two NGINX modules have green dots; the gateway, the load balancer, the database and the dashboard module, which are design only, have grey dots." width="720">
</p>

*Green: running. Grey: not deployed (design only). The live view never changes the design. Sample data.*

## Update a running application

Edit the draft, publish a new version and deploy it as above. The plan shows what changes:

- **Resources:** CPU and memory are resized in place (**Resize**). Disk size is not part of this: grow a volume in the Fabric Console ([volumes](../runbooks/volumes.md)).
- **Image or settings of a stateless module:** its replicas are replaced one at a time (**Replace**), as one application operation of kind *update*. Each new replica must pass its service's health check for a while before the old one leaves the service address and is deleted. If a new replica does not become healthy in time, the update stops, that replica is deleted, and the replicas still on the previous version keep serving. The toast then says *The update of … stopped: …*.
- **Image or settings of a single-instance or stateful module:** it is rebuilt in place after your confirmation (**Rebuild**). Its clients lose service while it is rebuilt.
- **Volumes:** a change to a module's volumes is not applied to a running instance; the plan keeps it and says so. Move the data to a new module to apply it.
- **More or fewer replicas:** extra replicas are created; replicas no longer in the design are removed only if you tick the box.
- **Connections:** instances created before are kept on the network they were created on; new connections apply to new instances (the plan warns about this).

**Roll back** by deploying an earlier version from the **Versions** tab. It takes the same path.

## Start, Restart, Shut down, Stop and Migrate

The buttons are on the Applications list and on the application's page. Which ones are enabled comes from the control plane: it knows your permissions and what is running. Disabled buttons say why in their tooltip, for example *already running*, *nothing is running* or *deploy a published version first*.

| Button | What it does | Offered when |
|---|---|---|
| **Start** | Starts every instance, providers first | Nothing is running (Stopped, or Degraded or Failed with nothing running) |
| **Restart** | Stops in dependency order and starts again, providers first. Clients are interrupted | Something is wrong while some instances run (Degraded or Failed) |
| **Shut down** | Asks each instance to shut down and gives it time, in dependency order: what depends on a module stops first. Data is kept | Something is running |
| **Stop** | Powers every instance off at once, in dependency order. Anything held only in memory is lost; data on disks and volumes is kept. Use it when Shut down does not work | Something is running |
| **Migrate…** | Moves every instance to one server you choose | Running, Degraded, Failed or Stopped |

Shut down, Stop and Restart ask first. When a single-instance or stateful module would lose service, the control plane says so in the same dialog and asks again (*… and interrupt service*). Only one operation runs per application; it is reported finished only when the cluster has confirmed every step. The **Deployments** tab lists past operations.

**Migrate…** first shows, per instance, where it runs now and what happens to it: *Keeps running*, *Stops while it moves*, *Moves (stopped)*, *Already there* or *Cannot move*, with the reason. Tick the box when instances must stop. Afterwards all instances share one server, so a module's replicas no longer survive that server's failure separately. The rules behind these verbs are in [ADR 0015](../adr/0015-application-lifecycle-verbs.md).

<p align="center">
  <img src="../screenshots/46-studio-migrate-1440x900.png" alt="The Migrate shop dialog: Server to move to node-3; a table of three instances with where each runs now and Stops while it moves; a note that all instances end up on node-3, so replicas share that server; a ticked box saying the three instances will stop while they move and clients lose service meanwhile; Cancel and Migrate." width="720">
</p>

*What would happen to each instance, before anything moves. Sample data.*

## Archive, restore and clean up

- **Archive application…** is on the application's **Settings** tab. It hides the application from the list; its drafts and versions are kept. An application that is running is refused (*stop the application before archiving it*): shut it down or stop it first. **Show archived** on the list finds it again, and **Restore application** brings it back.
- Archiving does not delete instances: they stay, stopped. To remove some of them, publish a version without those modules and deploy it with *Also delete the instances no longer in the design* ticked. The Studio deploys only a version with at least one deployable module, so it cannot remove the last one this way.
- **Volumes outlive their instances.** Removing a module or its instances keeps its volumes, so data is never deleted by accident. They are deleted in the Fabric Console with their name typed ([volumes](../runbooks/volumes.md)).

## Which modules deploy

Every catalog module can be designed and cabled. Only modules whose class has a *runtime* (an image Apelora knows how to run on Incus, tested on a cluster) are deployed; the rest are **design only**. The deploy dialog says which, per module: *Design only: … is design-only: its class has no runtime*. Components and custom modules are always design only. A design-only module is skipped: it gets no instance, and cables to it do not apply.

The [module catalog](../architecture/CATALOG.md) lists every module and which ones deploy today. Even for a deployable module, check its **Configuration** tab: settings marked *Kept in the design* do not reach what runs yet.

## If it goes wrong

| You see | Likely cause | What to do |
|---|---|---|
| **Deploy…** greyed out: *Deploying needs a control plane* | The Studio is not connected | Choose the chip in the header and sign in ([signing in](signing-in.md)) |
| *Nothing is published yet…* | Only a draft exists | Publish a version from the Designer |
| *This application is archived…* | It was archived | Restore it on its Settings tab |
| *The Apelora control plane is not reachable, so this design stays design-only.* | The API is down | [The control plane or the worker is down](../runbooks/api-outage.md) |
| *Design only* for every module | None of them has a runtime yet | Use deployable modules ([module catalog](../architecture/CATALOG.md)) |
| A **Conflict** row | An instance with that name exists that this application did not create | Rename the module, or create the application under another name |
| *Over quota: nothing is deployed.* | The organisation, project or environment quota is used up | Remove modules or replicas, or ask for a larger quota ([tenancy and quotas](../runbooks/tenancy-quotas.md)) |
| Jobs stay *queued* | No worker is running | Check Health in the Fabric Console ([the control plane or the worker is down](../runbooks/api-outage.md)) |
| A job fails, or keeps retrying | Incus refused or failed the change | Its error is shown in the dialog; see [troubleshooting](../runbooks/troubleshooting.md) |
| The deploy identity cannot see its project | The project or the certificate's restriction is wrong | [Deploy identity](../runbooks/deploy-identity.md) |
| *The update of … stopped: …* | A new replica did not become healthy | The old replicas still serve. Fix the cause and deploy again ([a replica fails its health check](../runbooks/replica-unhealthy.md)) |
| Status **Degraded** | A replica is down or failing its check | [A replica fails its health check](../runbooks/replica-unhealthy.md) |
| *Traffic stuck: a server is unreachable* in the Designer | A server is offline and the cluster refuses network changes until it returns | [A server fails](../runbooks/member-failure.md) |
| Modules cannot reach each other | A cable is missing, or connections are enforced and the rule is not what you expect | Check *Connections in this design*; [network incidents](../runbooks/network-incident.md) |
| *stop the application before archiving it* | It is still running | Shut it down or stop it, then archive |

## Before you rely on it

- Deploying, rolling replacement of stateless replicas, resizing a running container, and Start, Stop and Shut down have been run against a real test cluster. Rebuilding a stateful module through the whole path, and a rolling update that stops on a failing replica, have been run only against a simulated cluster. Resizing a virtual machine has not been tried.
- The Migrate dialog and its dry run have been tried only against a simulated cluster; the migrations themselves were run on a real one. Try a migration on a test application before you rely on it, especially for virtual machines.
- The capacity check is advice: Incus reserves nothing for limits, and root disks are not counted.
