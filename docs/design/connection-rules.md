# Connection rules: what a module may connect to

Status: **slices 1 and 5 built (2026-12-15): MOCK VERIFIED (unit and browser tests); slices 2 to 4 planned.** Related: [module ports](../architecture/MODULE-PORTS.md), [catalog](../architecture/CATALOG.md), [Studio MVP](../architecture/STUDIO-MVP.md), `packages/assembly-model/src/validate.ts`, `packages/module-catalog/src/roles.ts`.

## The problem

A cable is checked by its two ports alone: an output may reach an input of a compatible type (`portTypesCompatible`), in the right direction, within each port's number of cables. The check knows nothing about the software behind the ports, so the designer accepts designs that cannot work:

| # | Mistake | Example | Before slice 1 |
|---|---|---|---|
| 1 | A port the software does not have | NGINX or Apache httpd with a database output | Allowed: the catalog gave them one |
| 2 | Same protocol, wrong partner | A change-data-capture tool on a pooler or on a database that only speaks PostgreSQL's wire protocol, without its change stream | Allowed: all are `postgres` |
| 3 | "HTTP" is too broad | A dashboard's query output on a static web site instead of a metrics query API | Allowed: all are `http` |
| 4 | Wrong direction or role | A `metrics` output cabled to a dashboard, which reads a collector and does not collect | Allowed |
| 5 | Exposed to the internet | Gateway → load balancer → database | Allowed, no warning |
| 6 | Loops | Proxy → proxy → the first proxy; two databases replicating from each other | Only a cable from a module to itself is refused |
| 7 | A missing dependency | An application without the cache or database it cannot start without | Caught only where the catalog marks an input required; outputs are never required |
| 8 | Replication to another product | One database engine replicating into another | Mostly refused: replication connects only modules of the same class |

The port type stays the protocol. Every rule below adds to it, so a design that is right today stays right.

## Design

### 1. A role for each class (slice 1)

A class may say what kind of software it is: `role` in the module class (`MODULE_ROLES` in `packages/assembly-model/src/constants.ts`). The built-in roles are in `packages/module-catalog/src/roles.ts`; a class without a role is checked by its ports alone.

| Role | What it is | What it may open |
|---|---|---|
| `proxy` | Accepts traffic and forwards it: a gateway, load balancer, reverse proxy, web server or cache in front of a site | Only forwarding and reporting connections: `http`, `grpc`, `tcp`, `metrics`, `syslog` (`PROXY_OUTPUT_TYPES`) |
| `runtime` | Runs code someone else writes (an application server or language runtime) | Whatever its ports say: the application inside opens the database and cache connections |

Planned, in slice 2: `application` (a finished product with fixed needs), `datastore`, `collector` and `network`.

The built-in proxies are the gateway, HAProxy, Traefik, Envoy, Varnish, Caddy, NGINX and Apache httpd. NGINX and Apache httpd, as shipped here, serve files and pass requests on; they lost their database outputs. IIS keeps its SQL Server and directory outputs and is a `runtime`: it hosts the site's ASP.NET application in its own worker processes, and that application is what opens them.

**Rule `proxy-output` (warning).** An output on a `proxy` module whose type is not one it may open. The catalog gives proxies no such outputs, so the port comes from a design saved before they were removed, or was added in Properties → Ports. It is a warning, never an error, so that a saved design can still be published:

- with a cable or link tag on it: "… does not open postgres connections. The cable from its "db" output only opens a network path to the other module." Hint: connect the input to the application behind it instead, and remove the output;
- without one: "… so its "db" output does nothing." Hint: remove the output.

Nothing is removed from a design automatically.

**The sample.** The commerce stack had both NGINX modules cabled to PostgreSQL. It is now gateway → HAProxy → two NGINX → the shop application (Node.js) → PostgreSQL, with Grafana reading PostgreSQL: seven modules, seven cables. The NGINX modules keep their ids (`nginx-01`, `nginx-02`) and stay the modules that deploy; the application, like the rest, is design-only until its class has a runtime.

### 2. Capabilities (slice 2; fixes 2, 3 and 4)

Each class lists what it provides beyond its protocol, for example *PostgreSQL*, *PostgreSQL change stream*, *metrics query API*, *metrics collector*. A port may list what it needs from the other end. A cable or link tag whose other end lacks one of its needs is refused with the reason ("this port needs a PostgreSQL change stream; PgBouncer does not provide one"). A port with no needs accepts any compatible type, as now.

### 3. Rules over the whole design (slice 3; fixes 5, 6 and 7)

- **Exposure (warning).** A `datastore`, an admin interface or a metrics output that can be reached from a gateway, directly or through proxies.
- **Loops (error).** A cycle of forwarding cables between proxies, or of replication links.
- **Required outputs.** An output marked required (`optional: false`) must be connected, as required inputs are now (`required-port-unconnected`).

### 4. The class review (slice 4; fix 7)

Every class's ports, roles, capabilities and required marks are checked against the software's own configuration, with a catalog test that keeps each role's limits.

### 5. Application controls in the designer's top bar (slice 5)

Built. The designer's header shows the application's status and an **Application** menu button. The menu holds Deploy…, then Start, Restart, Shut down and Migrate…, then Stop on its own, the same commands and dialogs as the Applications list (`useLifecycleCommands` and `useDeployCommand` are shared with `LifecycleActions` and `DeployAction`). A menu keeps Publish the header's one primary button and keeps the header's toolbar on one line at 1440 px; the cost is one more click for a lifecycle action. An action that cannot be used stays in the menu, disabled, with its reason written under it. Without a control plane every action is disabled and says so. The menu opens with Enter, Space or the down arrow, moves with the arrow keys, Home and End, and closes with Escape, Tab or a click outside. On a narrow screen it lines up with the button's left edge so it stays on screen.

## How it is checked

All rules run in `validateAssembly`, which the canvas, the validation panel and the Properties window share. The control plane does not check cables, so a design with errors can be published through it; only the Studio's local mode (no control plane) refuses to publish one. Warnings never block. Making the control plane refuse such designs is open (below).

## Evidence and open points

- Slice 1 is MOCK VERIFIED: unit tests (`packages/module-catalog/src/model.test.ts`, *connection rules*) check that every role names a class, that no proxy has an output it may not open, and both forms of the warning; the browser tests run on the new sample.
- Slice 5 is MOCK VERIFIED: browser tests (`tests/e2e/studio-applications.spec.ts`, *the Designer's Application menu…* and *the Designer's header shows…*) check every action with its reason offline, the keyboard path, Shut down and Start against a stubbed control plane, one primary button, the accessibility rules on the open menu, and that the menu stays on a 390 px screen.
- Only the proxy classes were reviewed in slice 1. The other classes keep their ports until slice 4.
- The control plane does not run these rules; a design with errors is refused only by the Studio's local mode.
- A design saved before slice 1 keeps its cable from NGINX to the database and its network rule until someone removes it; the warning names it.
