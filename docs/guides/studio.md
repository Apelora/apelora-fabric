# Designing in the Studio

This page is for people who design applications in Apelora Studio: placing modules, cabling their ports, and setting what each module needs before it is deployed. You need the Studio open in a browser; to keep applications on the server and deploy them, also a control plane to sign in to ([signing in](signing-in.md)). For a guided first run, start with [your first application](first-application.md); deploying is covered in [deploying and updating applications](deploying-applications.md).

## Where designs live

The Studio has two places to design, both reached from the header:

| Place | What it is | Where it is kept |
|---|---|---|
| **Applications** | Designs you can version, deploy and operate. Each opens on its own workspace with the tabs Overview, Designer, Deployments, Monitoring, Versions and Settings | On the control plane when the header chip says **Control plane · *you***; in this browser when it says **This browser · not connected** |
| **Assembly library** | A scratch canvas for trying things out | Always in this browser |

Choose the chip in the header to connect: the **Connect to a control plane** dialog offers your organisation's identity provider, an Apelora account, or **Use an access token instead**. Without a control plane, applications can be designed and published in this browser, but nothing can run.

An application's **Designer** tab and the Assembly library are the same editor. The rest of this page describes that editor.

<p align="center">
  <img src="../screenshots/15-networked-stack-link-tags-1440x900.png" alt="Apelora Studio editor. The module catalog on the left lists categories with tiles. The canvas shows a gateway cabled to a load balancer, which is cabled to two NGINX modules; the NGINX modules are cabled to a database, and a dashboard module reads from it. Small coloured lan flags mark terminals linked by a link tag. The validation chip at the bottom says No issues." width="720">
</p>

*The editor: catalog on the left, canvas on the right, validation and totals at the bottom left. Sample data.*

## The canvas and the catalog

- **Add a module:** drag a tile from the catalog onto the canvas, or click a tile to place it. **Search modules** narrows the list. Right-click empty canvas and choose **Add module** for the same list as a menu.
- **Select and move:** the **Select tool** (V) selects by click or by dragging a box; the **Pan tool** (H), or holding Space, moves the view. Arrow keys nudge the selection (Shift moves ten times as far).
- **Look:** the strip above the canvas has **Zones**, **Tidy** (arranges modules left to right along the cables, Shift+T), and toggles for the grid, port and link labels, the patch-cable look, right-angle cables, the **Overview map** and snap to grid. **Compact**, **Comfortable** and **Expanded** in the header change how large modules are drawn.
- **Find:** Ctrl+K opens **Find a module**.
- **Right-click anything** for every action on it: a module, a port, a cable, a zone or empty canvas.

How a module looks (zones, density, layout, colours) never changes what is deployed. Only modules, their settings and their cables do.

## Modules and ports

A module is one part of the application: a web server, a database, a gateway. Each has **ports**:

- **Inputs on the left** accept connections; **outputs on the right** open them. A cable always runs from an output to an input.
- Every port has a **protocol** (`http`, `postgres`, `tcp`, `network` and so on) shown on the cable as a label.
- A port can be **Required** (the design is invalid until it is connected) and can **Allow several cables** or accept only one.

A new module is named after its class with a number, for example `nginx-01`. That name is also its id. The id is what the deployment uses: its instances are named `<application>-<module id>`, for example `shop-nginx-01`.

## Cables and what they become

Drag from an output to an input. While you drag, compatible ports light up. A cable that cannot work is refused with the reason, for example *Connections must run from an output port (right) to an input port (left).* or *web (http) cannot feed sql (postgres).*

Right-click a port and choose **Add module that connects here** (on an output) or **Add module that feeds this** (on an input) to place a compatible module and cable it in one step. Modules that speak the same protocol are listed first.

<p align="center">
  <img src="../screenshots/11-context-menu-port-1440x900.png" alt="The right-click menu of a database's sql port, titled postgresql-01 · sql (postgres), with the entries Add module that feeds this, Rename port…, Protocol type, Link by name, Allow several cables (ticked), Required (ticked), Unplug cables (3), Move up, Move down and Delete port." width="720">
</p>

*Everything a port offers is on its right-click menu. Sample data.*

A **link tag** connects terminals by name instead of a drawn cable: give two or more terminals the same tag (port menu, **Link by name**, or a cable's **Convert to link tag**). Tags follow the same rules as cables. Use them for repeated side links such as monitoring.

When the application is deployed, cables are not drawings any more:

- **Each cable allows one service.** The consumer (the module on the output side) may reach the provider (the module on the input side) on that protocol's port. Everything else between the application's instances is rejected. Only cables between modules that are deployed apply.
- **Each consumer is told where its provider is.** For every cable it gets an environment variable `APELORA_SERVICE_<PROVIDER>`, the provider's module id in capitals with `-` as `_` (for `nginx-01`, `APELORA_SERVICE_NGINX_01`). It holds the provider's service address when it has one, otherwise its instance name.
- **A gateway stands for the outside world.** What a gateway is cabled to is published: reachable from outside the application at a service address.
- **Internet access** is separate from cables. In the module's Properties, **Internet access** is **None** (the default), **Web and DNS (ports 80, 443, 53)** or **Any port**. It only opens the way out of the application; inside it, only cables allow traffic.

These rules are enforced only when the installation is set up for it. The deploy review says when they are not: *connections are not enforced: the control plane has no network uplink (APELORA_NETWORK_UPLINK); instances share the project's network*, or, for a gateway, *not published: … (publishing needs enforced connections and APELORA_SERVICE_ADDRESSES)*. The settings are in the [settings reference](../architecture/SETTINGS.md); ports and protocols are listed in [module ports](../architecture/MODULE-PORTS.md).

## The Properties window

Double-click a module (or right-click, **Properties…**, or select it and press Enter). The window has four tabs: **General**, **Configuration**, **Ports** and **Issues**.

<p align="center">
  <img src="../screenshots/02-properties-window-1440x900.png" alt="The Properties window of a load-balancer module over the canvas, with the tabs General, Configuration (13), Ports (4) and Issues. The General tab shows the Instance name field, the class, id, network and size, and the Resources (request) fields vCPU 1 and Memory MiB 512, followed by a Metrics section." width="720">
</p>

*The General tab of a module's Properties. Sample data.*

### General

- **Instance name:** the name shown on the canvas.
- **Resources (request):** **vCPU** and **Memory MiB**. They become the instance's limits when it is created, and a later deployment resizes a running instance in place.
- **Availability** (modules that can be deployed):
  - A *stateless* module shows **Replicas**: interchangeable copies, at most nine. *Stateless: replicas run on different cluster members, and a lost one is recreated automatically.*
  - A *singleton* or *stateful* module runs as one instance: *A lost instance is reported, not recreated automatically.*
  - A virtual machine module has **Keep running when moved (live migration)**: it moves to another server with a pause of under a second. It cannot be combined with volumes on its server's own disks.
- **Volumes** (singleton and stateful modules): **Add volume** adds a name, a mount path and a size in GiB, up to four per module. Each instance gets its own. **Where the data lives** is one choice for all of a module's volumes:
  - **On its server's own disks:** the data stays on that server.
  - **On the shared pool: restarts on another server:** after its server fails and is fenced, the module restarts elsewhere with its data. The installation needs a shared pool (`APELORA_SHARED_POOL`); without one the plan is refused.

  Stateless modules have no volumes. Removing a module keeps its data; volumes are deleted in the Fabric Console ([volumes](../runbooks/volumes.md)).
- **Application check:** a **Readiness command** run inside each instance, with a time limit of 1 to 15 seconds (5 by default). The instance counts as ready when the command exits 0, which catches an application that hangs behind an open port. Arguments are separated by spaces, without a shell. Some classes bring their own check, marked *From … 's class*.
- **Internet access:** see above.
- **Save as custom module…** turns this module, with its ports, into a reusable module in the catalog's **Custom** group.

### Configuration

The module's own settings, grouped, with **reset** per field and **Reset all**. A changed field is marked •. A field that is wrong is outlined and says why.

For a module that can be deployed, not every setting reaches what runs yet. The tab says how many do (*N of M settings change the running module; the others are kept in the design.*), and each other field says *Kept in the design: not applied to the running module yet.* Settings are only ever applied to deployable modules.

Some fields are **asked when the application is deployed**: a name, a public address, or a secret reference. They appear again in the deploy dialog under **Setup**, so each deployment can give its own value. A secret field takes a short reference name such as `db-password`, never the secret itself. Such a field reaches the instance as an environment variable (`SETUP_<FIELD>`, or `SECRET_<FIELD>` for a reference); when the image does not read it, the field says so.

### Ports and Issues

**Ports** lists inputs and outputs with their name, link tag, protocol, *multi* and *required*, and lets you add, reorder and delete ports. **Issues** lists this module's validation problems.

### The application as a whole

Right-click empty canvas and choose **Assembly properties…**. Besides counts and the requested total, it has a **Resource budget**: a minimum and maximum vCPU and memory for the whole application, replicas counted. A design outside its budget is refused before the deploy preview, with the reason (for example *The application asks for 6 vCPU, above the maximum of 4.*).

## Zones and components

- **Zones** are labelled shapes behind modules, for grouping them visually: **Zones** in the strip, or select modules and right-click, **Wrap in zone**. A zone has no effect on deployment.
- A **component** packs several modules into one box with their outside ports: select at least two and press Ctrl+G (**Group into component…**); Ctrl+Shift+G ungroups. A component is not deployed as such: the deploy dialog lists it as design only.

## Custom modules

**Create module…** at the top of the catalog, or **Save as custom module…** on a module, opens the module designer: name, category, ports, resources, icon (generic icons only) and configuration fields. Custom modules are kept in this browser and travel inside exported designs. They have no runtime, so they are design only. The **Custom** group's **Export** and **Import** move them between browsers as a catalog file.

## Saving, undo, import and export

- **It saves by itself.** There is no Save button. The header says **All changes saved**, **Saving…**, or, for an application, **Changed elsewhere** or **Could not save**. An application's draft is saved on the control plane; the Assembly library in this browser. If someone else saved the same application meanwhile, the dialog *This draft changed elsewhere* offers **Load the newest draft (discard my changes)** or **Keep mine and overwrite**.
- **Undo and redo:** Ctrl+Z and Ctrl+Shift+Z, up to 100 steps.
- **Rename the design:** double-click its name in the strip above the canvas (Enter saves, Escape cancels). An application's own name cannot change, because its instances are named after it.
- **Export JSON** saves the design as a file, with any custom modules it uses. The arrow beside it offers **Image (SVG)**, **Image (PNG)**, **Print…** and **Share link…**.
- **Import** reads a design file. It is checked first: a file that is not valid is refused with the reasons, and your current design is not touched. A valid import replaces the canvas; Undo brings the previous design back. On the **Applications** list, **Import** creates a new application from a file instead.
- **Snapshots** (the clock button) saves named restore points of the design in this browser, to compare and restore.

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

The validation chip at the bottom left says **No issues** or counts errors and warnings; open it for the list. Each message has a hint. Errors do not stop the design from saving or being published, so fix them first: an application with an unconnected required input or a refused cable will not work as drawn. The control plane refuses to publish only a draft that is structurally broken (*the draft has problems: …*).

| Message | What to do |
|---|---|
| *nginx-01: required input "in" is not connected.* | Connect an output of that protocol to it, or untick **Required** on the port |
| *… (http) cannot feed … (postgres).* | Choose an input of the same protocol |
| *Connections must run from an output port (right) to an input port (left).* | Drag from a right-hand port to a left-hand port |
| *A module cannot be connected to itself.* | Connect it to another module |
| *… on … accepts only one connection.* | Unplug the existing cable, or tick **Allow several cables** |
| *These ports are already connected.* | Select the existing cable instead |
| *Tag “…” has … input but nothing feeds it.* / *Tag “…” has no listening input.* | Give an output (or an input) terminal the same tag |
| *…: … is required.* / *must be a whole number.* / *must be at least …* / *is not an allowed option.* | Fix the field on the module's Configuration tab |
| *…: … must be a secret reference name.* | Enter a short name such as `db-password`; never paste the secret |
| *…: module class … is not in the catalog.* | The design uses a module this Studio does not know (often a custom module from another browser): import its catalog file, or replace the module |
| *The application asks for … vCPU, above the maximum of …* | Lower a module's vCPU or replicas, or raise the budget in Assembly properties |
| *… requests … vCPU / … MiB.* (warning) | Check the request against your servers |
| *The assembly has no modules.* (warning) | Drag modules from the catalog onto the canvas |

When importing a file, the reasons are listed instead, for example *Not valid JSON: …* or *editor.nodes: missing layout for module "…".*

## If it goes wrong

| You see | Why | What to do |
|---|---|---|
| **Could not save** next to the design's name | The control plane did not accept the draft or is unreachable | Hover it for the reason; check the chip in the header; see [the control plane or the worker is down](../runbooks/api-outage.md) |
| **Changed elsewhere** | Someone saved this application since you opened it | Choose which draft to keep in the dialog |
| *The draft is not saved yet, so it cannot be published.* | Publishing uses what is saved | Wait for **All changes saved**, or fix the save problem first |
| A cable is refused while you drag | The protocols or directions do not match | Read the message; use **Add module that connects here** to find a compatible module |
| A module is listed as *Design only* when you deploy | Its class has no runtime yet, or it is a component or a custom module | See [which modules deploy](deploying-applications.md#which-modules-deploy) |
| **Mock · Design only** in the header | The editor is not showing a deployed application | Open the application's Designer from the Applications list after it is deployed |

## Before you rely on it

- Volumes, *Where the data lives* and the application check have been exercised in the browser against a simulated control plane; what they ask for has been run against a real cluster through the API. Check a module with volumes on a test application first.
- Connections, publishing and internet access are enforced only with the network settings named above. Publishing also needs the network outside to route the service addresses to the application's network.
- A setting marked *Kept in the design* does not change what runs. Check the Configuration tab of each deployable module.
