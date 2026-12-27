# Designing in the Studio

Design an application in Apelora Studio: place modules, cable their ports and set what each needs before it is deployed. You need the Studio in a browser, and a control plane to deploy.

New to the Studio? Start with [your first application](first-application.md). Deploying is covered in [deploying and updating applications](deploying-applications.md). To keep applications on the server and deploy them, sign in to a control plane ([signing in](signing-in.md)).

## Where designs live

The Studio has two places to design. Both are reached from the header.

| Place | What it is | Where it is kept |
|---|---|---|
| **Applications** | Designs you can version, deploy and operate. Each opens on its own workspace with the tabs Overview, Designer, Deployments, Monitoring, Versions and Settings | On the control plane when the header chip says **Control plane · *you***. In this browser when it says **This browser · not connected**. While it says **Looking for the control plane…**, just after a page loads, **New application** and **Import** are greyed out |
| **Assembly library** | A scratch canvas for trying things out | Always in this browser |

To connect, choose the chip in the header. The **Connect to a control plane** dialog offers your organisation's identity provider, an Apelora account, or **Use an access token instead**. Without a control plane you can design and publish applications in this browser, but nothing can run.

An application's **Designer** tab and the Assembly library are the same editor. The rest of this page describes that editor.

In an application's Designer, the header also shows the application's status and an **Application** menu beside **Publish version…**. The menu has **Deploy…**, **Start**, **Restart**, **Shut down**, **Migrate…** and **Stop**, the same actions as the Applications list ([what each one does](deploying-applications.md#start-restart-shut-down-stop-and-migrate)). An action that cannot be used now is greyed out with the reason under it.

<p align="center">
  <img src="../screenshots/15-networked-stack-link-tags-1440x900.png" alt="Apelora Studio editor. The module catalog on the left lists categories with tiles. The canvas shows a gateway cabled to a load balancer, which is cabled to two NGINX modules; both NGINX modules are cabled to a Node.js application module, which is cabled to a database, and a dashboard module reads from the database. Small coloured lan flags mark terminals linked by a link tag. The validation chip at the bottom says No issues." width="720">
</p>

*The editor: the catalog on the left, the canvas on the right, validation and totals at the bottom left. Sample data.*

## The canvas and the catalog

- **Add a module.** Drag a tile from the catalog onto the canvas, or click a tile to place it. **Search modules** narrows the list. Press ↓ to focus the first match, then Enter to add it. Escape clears the search. You can also right-click empty canvas and choose **Add module**.
- **Modules that run.** A tile with a dashed border can only be drawn: a deployment leaves it out. Tick **Ready to deploy** to see only the modules that a deployment runs, with **Gateway** and **Network** ([which modules deploy](deploying-applications.md#which-modules-deploy)).
- **Select and move.** The **Select tool** (V) selects by click, or by dragging a box. The **Pan tool** (H), or holding Space, moves the view. Arrow keys nudge the selection. With Shift they move it ten times as far.
- **Change the look.** The strip above the canvas has **Zones** and **Tidy**. **Tidy** (Shift+T) arranges modules from left to right along the cables. The strip also has switches for the grid, port and link labels, the patch-cable look, right-angle cables, the **Overview map** and snap to grid. **Compact**, **Comfortable** and **Expanded** in the header change how large modules are drawn.
- **Find a module.** Ctrl+K opens **Find a module**.
- **Open a menu.** Right-click a module, port, cable, zone or empty canvas. To reach a port with the keyboard, select its module, Tab to the port and press Enter.
- **Open a shell or application client.** On a deployed module, choose the terminal icon or right-click and look under **Instance access**. Each replica lists its available programs. See [Terminal sessions](terminal-sessions.md#open-a-terminal).

How the design looks never changes what is deployed. That includes zones, density, layout and colours. Only modules, their settings and their cables are deployed.

## Modules and ports

A module is one part of the application, such as a web server, a database or a gateway. Each module has **ports**, the points where cables attach.

- **Inputs are on the left.** They accept connections.
- **Outputs are on the right.** They open connections.
- A cable always runs from an output to an input.
- Every port has a **protocol**, such as `http`, `postgres`, `tcp` or `network`. The cable shows it as a label.
- A port can be **Required**. The design is invalid until a required port is connected.
- A port can **Allow several cables**, or accept only one.

A new module is named after its class with a number, for example `nginx-01`. That name is also its id. Its instances are named after the id: `<application>-<module id>`, for example `shop-nginx-01`.

## Cables and what they become

Each port is drawn as a ring: hollow while it is free, and with a dot in its centre once a cable or a link tag is connected. To cable two modules, drag from an output to an input. While you drag, a green halo marks each port that can accept the cable. Ports that are full or already connected to the same endpoint stay dim. A cable that cannot work is refused, and the message says why. For example: *Connections must run from an output port (right) to an input port (left).* or *web (http) cannot feed sql (postgres).*

To place a compatible module and cable it in one step, right-click a port. Choose **Add module that connects here** on an output, or **Add module that feeds this** on an input. Modules that speak the same protocol are listed first.

<p align="center">
  <img src="../screenshots/11-context-menu-port-1440x900.png" alt="The right-click menu of a database's sql port, titled postgresql-01 · sql (postgres), with the entries Add module that feeds this, Rename port…, Protocol type, Link by name, Allow several cables (ticked), Required (ticked), Unplug cables (2), Move up, Move down and Delete port." width="720">
</p>

*Everything a port offers is on its right-click menu. Sample data.*

A **link tag** connects ports by name instead of by a drawn cable. Give two or more ports the same tag: choose **Link by name** on the port's menu, or **Convert to link tag** on a cable's menu. Tags follow the same rules as cables. Use them for repeated side links, such as monitoring.

Once the application is deployed, cables are no longer drawings. They become rules:

- **Each cable allows one service.** The module on the output side (the consumer) may reach the module on the input side (the provider) on that protocol's port. All other traffic between the application's instances is rejected. Only cables between modules that are deployed count.
- **Each consumer is told where its provider is.** For every cable it gets an environment variable that names the provider and holds its address. The details are in [names and addresses](#names-and-addresses).
- **A gateway stands for the outside world.** What a gateway is cabled to is published. It becomes reachable from outside the application at a service address.
- **Internet access is separate from cables.** In the module's Properties, **Internet access** is **None** (the default), **Web and DNS (ports 80, 443, 53)** or **Any port**. It opens only the way out of the application. Inside the application, only cables allow traffic.

These rules are enforced only when the installation is set up for them. When it is not, the deploy review says so. See [enforcement](#when-connections-are-not-enforced).

## The Properties window

To open a module's Properties, double-click it. You can also right-click it and choose **Properties…**, or select it and press Enter. The window has four tabs: **General**, **Configuration**, **Ports** and **Issues**.

<p align="center">
  <img src="../screenshots/02-properties-window-1440x900.png" alt="The Properties window of a load-balancer module over the canvas, with the tabs General, Configuration (13), Ports (4) and Issues. The General tab shows the Instance name field, the class, id, network and size, and the Resources (request) fields vCPU 1 and Memory MiB 512, followed by a Metrics section." width="720">
</p>

*The General tab of a module's Properties. Sample data.*

### General

- **Instance name** is the name shown on the canvas.
- **Resources (request)** has **vCPU** and **Memory MiB**. They become the instance's limits when it is created. A later deployment resizes a running instance in place.
- **Internet access** is described [above](#cables-and-what-they-become).
- **Save as custom module…** turns this module, with its ports, into a reusable module in the catalog's **Custom** group.

**Availability** appears on modules that can be deployed. What it offers depends on the kind of module:

- A *stateless* module shows **Replicas**: from 1 to 9 interchangeable copies. The window says *Stateless: replicas run on different cluster members, and a lost one is recreated automatically.*
- A *singleton* or *stateful* module runs as one instance. The window says *A lost instance is reported, not recreated automatically.* With its data on the shared pool (see **Volumes** below), it says that the module restarts on another server if its server fails.
- A virtual machine module has **Keep running when moved (live migration)**. With it, the machine moves to another server with a pause of under a second. It cannot be combined with volumes on its server's own disks.

**Volumes** appear on singleton and stateful modules. A volume is a disk for the module's data that outlives its instance.

1. Choose **Add volume**. A row appears with a name, a mount path and a size in GiB. A module can have up to four volumes, and each instance gets its own.
2. Choose **Where the data lives**. The choice applies to all of the module's volumes:
   - **On its server's own disks.** The data stays on that server.
   - **On the shared pool: restarts on another server.** If its server fails, the module restarts on another server with its data, once the failed server is proven stopped (fenced). The installation needs a shared pool. Without one, the plan is refused.

Stateless modules have no volumes. Removing a module keeps its data. Volumes are deleted in the Fabric Console ([volumes](../runbooks/volumes.md)).

**Application check** lets you say when an instance is ready:

- Enter a **Readiness command**. It runs inside each instance. Arguments are separated by spaces, and no shell is used.
- Set its time limit, from 1 to 15 seconds. The default is 5.
- The instance counts as ready when the command exits with 0. This catches an application that hangs behind an open port.
- Some classes bring their own check. It is marked *From … 's class*.

### Configuration

This tab holds the module's own settings, in groups. Each field has **reset**, and the tab has **Reset all**. A changed field is marked •. A field with a wrong value is outlined and says why.

For a module that can be deployed, not every setting reaches the running module yet:

- The tab says how many do: *N of M settings change the running module; the others are kept in the design.* When all do, it says *All N settings change the running module.* When none do, it says *None of these settings changes the running module yet.*
- Each other field says *Kept in the design: not applied to the running module yet.*
- Settings are only ever applied to deployable modules.

Some fields are **asked when the application is deployed**. They are a name, a public address or the name of a secret.

- They appear again in the deploy dialog under **Setup**, so each deployment can give its own value.
- A secret field takes a short name, such as `db-password`. Never type the secret itself. You give it a value when you deploy ([secrets](deploying-applications.md#secrets)).
- The value reaches the instance as an environment variable. When the module's image does not read it, the field says so. See [names and addresses](#names-and-addresses) for the variable names.

#### Extra packages

The Linux modules have the field **Extra packages**: Linux base, Debian, Ubuntu, Alpine, Rocky Linux, AlmaLinux, Fedora and openSUSE. Apelora installs what you list with the module's own package manager.

1. Type the package names with spaces between them, for example `htop curl`. Use the names of that distribution.
2. On the **General** tab, set **Internet access** to **Web and DNS**. Without it the packages cannot be downloaded, and the field says so.
3. Publish and deploy.

You can add a name later. The next deployment installs it while the module keeps running. If you take a name out, the package stays installed: remove it yourself in a [terminal as root](terminal-sessions.md#work-as-root).

#### Secrets for your own programs

The Linux container modules also have the field **Secrets**. Name the application's secrets that programs in the module need, with spaces between them, for example `db-password`. Each arrives as a file in `/etc/apelora/secrets`, which root can read ([secrets](deploying-applications.md#secrets)). When you add a name to a module that runs, the next deployment restarts it. Its disk is kept.

### Ports and Issues

**Ports** lists the inputs and outputs with their name, link tag, protocol, *multi* and *required*. Here you add, reorder and delete ports.

**Issues** lists this module's validation problems.

### The application as a whole

Right-click empty canvas and choose **Assembly properties…**. It shows counts and the total resources requested. It also has a **Resource budget**: a minimum and a maximum for the whole application's vCPU and memory, with replicas counted. A design outside its budget is refused before the deploy preview, with the reason. For example: *The application asks for 6 vCPU, above the maximum of 4.*

## Zones and components

- **Zones** are labelled shapes behind modules. They group modules visually. Use **Zones** in the strip, or select modules, right-click and choose **Wrap in zone**. A zone has no effect on deployment.
- A **component** packs several modules into one box, showing only their outside ports. Select at least two modules and press Ctrl+G (**Group into component…**). Ctrl+Shift+G ungroups. A component is not deployed as such: the deploy dialog lists it as design only.

## Custom modules

To define your own module, choose **Create module…** at the top of the catalog, or **Save as custom module…** on a module. The module designer opens. Set the name, category, ports, resources, icon and configuration fields. Only generic icons are offered.

On the **Image** tab, name the container image the module runs ([run an image of your own](deploying-applications.md#run-an-image-of-your-own)). Without an image, the module is only drawn: it is design only.

- Custom modules are kept in this browser.
- They travel inside exported designs. A design keeps the definition it was saved with. When this browser has another one, the module's **General** tab says so and offers **Use the one in my catalog**.
- **Save as custom module…** on a module that deploys keeps what it runs. Choose **Use an image of my own** on the **Image** tab to change that.
- To move them between browsers, use **Export custom modules** and **Import custom modules** in the catalog's **Custom** group. They travel as a catalog file.

## Saving, undo, import and export

- **It saves by itself.** There is no Save button. The header says **All changes saved** or **Saving…**. For an application it can also say **Changed elsewhere** or **Could not save**.
- **Where it saves.** An application's draft is saved on the control plane. The Assembly library is saved in this browser.
- **Someone else saved meanwhile.** The dialog *This draft changed elsewhere* offers **Load the newest draft (discard my changes)** or **Keep mine and overwrite**.
- **Undo and redo.** Ctrl+Z and Ctrl+Shift+Z, up to 100 steps.
- **Rename the design.** Double-click its name in the strip above the canvas. Enter saves and Escape cancels. An application's own name cannot change, because its instances are named after it.
- **Export.** **Export JSON** saves the design as a file, with any custom modules it uses. The arrow beside it offers **Image (SVG)**, **Image (PNG)**, **Print…** and **Share link…**.
- **Import.** **Import** reads a design file and checks it first. A file that is not valid is refused with the reasons, and your current design is not touched. A valid import replaces the canvas, and Undo brings the previous design back. On the **Applications** list, **Import** creates a new application from a file instead.
- **Snapshots.** The clock button saves named restore points of the design in this browser. You can compare and restore them.

## Keyboard shortcuts

Press **?** for the full sheet.

| Keys | Action |
|---|---|
| V / H, or hold Space | Select tool / pan tool |
| F, + / − | Fit to view, zoom in / out |
| Ctrl+K | Find a module |
| Ctrl+Z / Ctrl+Shift+Z | Undo / redo |
| Ctrl+C / V / D | Copy / paste / duplicate |
| Ctrl+A, Del | Select all, delete the selection |
| F2, Enter | Rename, open properties |
| Ctrl+G / Ctrl+Shift+G | Group into a component / ungroup |
| Shift+T | Tidy layout |

## Validation messages

The validation chip at the bottom left says **No issues**, or counts errors and warnings. Open it for the list. Each message has a hint.

Errors do not stop the design from saving or being published. Fix them anyway: an application with an unconnected required input or a refused cable will not work as drawn. The control plane refuses to publish only a draft that is broken in its structure. It then says *the draft has problems: …*.

| Message | What to do |
|---|---|
| *nginx-01: required input "in" is not connected.* | Connect an output of that protocol to it, or untick **Required** on the port |
| *… (http) cannot feed … (postgres).* | Choose an input of the same protocol |
| *Connections must run from an output port (right) to an input port (left).* | Drag from a right-hand port to a left-hand port |
| *A module cannot be connected to itself.* | Connect it to another module |
| *… on … accepts only one connection.* | Unplug the existing cable, or tick **Allow several cables** |
| *These ports are already connected.* | Select the existing cable instead |
| *Tag “…” has … input but nothing feeds it.* / *Tag “…” has no listening input.* | Give an output, or an input, the same tag |
| *…: … is required.* / *must be a whole number.* / *must be at least …* / *is not an allowed option.* | Fix the field on the module's Configuration tab |
| *…: … is not a package name.* | Put spaces between the names, not commas. A name has only letters, digits and `. _ + -` |
| *…: its extra packages cannot be downloaded, because its Internet access is None.* (warning) | Set **Internet access** to **Web and DNS** on the module's General tab |
| *…: … must be a secret reference name.* | Enter a short name such as `db-password`. Never paste the secret |
| *…: module class … is not in the catalog.* | The design uses a module this Studio does not know, often a custom module from another browser. Import its catalog file, or replace the module |
| *The application asks for … vCPU, above the maximum of …* | Lower a module's vCPU or replicas, or raise the budget in Assembly properties |
| *… requests … vCPU / … MiB.* (warning) | Check the request against your servers |
| *The assembly has no modules.* (warning) | Drag modules from the catalog onto the canvas |

When you import a file, the reasons are listed instead. For example: *Not valid JSON: …* or *editor.nodes: missing layout for module "…".*

## If it goes wrong

| What you see | Why | What to do |
|---|---|---|
| **Could not save** next to the design's name | The control plane did not accept the draft, or cannot be reached | Hover it for the reason. Check the chip in the header. See [the control plane or the worker is down](../runbooks/api-outage.md) |
| **Changed elsewhere** | Someone saved this application since you opened it | Choose which draft to keep in the dialog |
| *The draft is not saved yet, so it cannot be published.* | Publishing uses what is saved | Wait for **All changes saved**, or fix the save problem first |
| A cable is refused while you drag | The protocols or directions do not match | Read the message. Use **Add module that connects here** to find a compatible module |
| A module is listed as *Design only* when you deploy | Its class has no runtime yet, it is a component, or it is a custom module without an image | See [which modules deploy](deploying-applications.md#which-modules-deploy) |
| **Mock · Design only** in the header | The editor is not showing a deployed application | Open the application's Designer from the Applications list after it is deployed |

## Details

### Names and addresses

For every cable, the consumer gets the variable `APELORA_SERVICE_<PROVIDER>`. `<PROVIDER>` is the provider's module id in capitals, with `-` written as `_`. For `nginx-01` it is `APELORA_SERVICE_NGINX_01`. It holds the provider's service address when it has one, and its instance name otherwise.

A field asked at deploy time reaches the instance as `SETUP_<FIELD>`. A module that uses a secret gets it as a file in `/etc/apelora/secrets`. Where a module's image uses no secret, only the name reaches it, as `SECRET_<FIELD>`.

### When connections are not enforced

The deploy review says when the installation cannot enforce what the cables say:

- *connections are not enforced: the control plane has no network uplink (APELORA_NETWORK_UPLINK); instances share the project's network*
- *this cannot be deployed: the Incus project … may not use the network …*: whoever runs Apelora allows the network in that project ([changing the uplink](servers-and-network.md#an-example-plan)). Nothing is deployed until then.
- for a gateway: *not published: … (publishing needs enforced connections and APELORA_SERVICE_ADDRESSES)*

The shared pool for **On the shared pool: restarts on another server** is set with `APELORA_SHARED_POOL`.

These settings are described in the [settings reference](../architecture/SETTINGS.md). Ports and protocols are listed in [module ports](../architecture/MODULE-PORTS.md).

## Before you rely on it

- Volumes, *Where the data lives* and the application check have been tried in the browser against a simulated control plane. What they ask for has been run against a real cluster through the API. Try a module with volumes on a test application first.
- Connections, publishing and internet access are enforced only with the network settings named above.
- Publishing also needs the network outside to route the service addresses to the application's network.
- A setting marked *Kept in the design* does not change what runs. Check the Configuration tab of each deployable module.
