# Module port placement

This page sets out where ports sit on a module and what the standard port names mean. Every module follows the same rules, so a diagram reads the same way whichever modules are in it. Use it when you read a design, and when you add a module to the catalog.

A *port* is a connection point on a module, also called a terminal. A *cable* joins an output of one module to an input of another. The full list of modules and their ports is in the [module catalog reference](CATALOG.md). The sizes on screen are in the [Studio specification](STUDIO-MVP.md).

## Placement rules

Inputs are on the left side of a module and outputs on the right.

| Side | Order, top to bottom | Why |
|---|---|---|
| Left: inputs | 1. The main service input, such as `in`, `http`, `sql` or `kv`. 2. Other service inputs. 3. `net`, always last | Traffic enters on the left. The network card is always in the same place, at the bottom of the inputs |
| Right: outputs | 1. The main downstream link, such as `out`, `db` or `lan`. 2. Links to peers or replicas, such as `repl` or `peer`. 3. Caches, stores and brokers. 4. `mon`, always last | Data leaves on the right. Metrics are always the lowest output, so collectors are cabled the same way to every module |

Each module also follows these rules. A unit test checks them for every catalog module (`packages/module-catalog/src/model.test.ts`).

| Rule | Detail |
|---|---|
| At most 3 inputs and 4 outputs | A compact module is 96 units tall and holds two ports per side. A third row makes it 114 units tall, a fourth 132. A module meant to stay compact has one service input plus `net`, and one or two outputs |
| Short names | At most 8 characters, in lower case, so the name fits beside the 30-unit logo: `in`, `out`, `db`, `cache`, `store`, `mq`, `repl`, `peer`, `mon`, `net`, `wan`, `lan`. The longer explanation is the port's description, shown as a tooltip |
| One protocol per port | The cable's colour shows the protocol. An output connects to an input of the same protocol. An input of type `tcp` accepts any protocol carried over TCP or UDP |
| How many cables | A server's input accepts many cables, one per client. A client's output that names *the* database, origin or store accepts one. Replication, peer and metrics outputs accept many |
| Required ports | A server's service input is required: an unconnected server is flagged. Outputs are optional. `net` is optional: without a cable, the module joins the default network |
| Operating systems | Debian, Ubuntu, Alpine, Rocky, AlmaLinux, Fedora, openSUSE and Linux base have only `net`. Add ports in the Studio's inspector when you turn one into an application |
| The Network module | The one exception to "`net` last": it has no `net` input. Its `net` is an output that other modules join |

## Standard ports

| Name | Protocol | Side | Meaning |
|---|---|---|---|
| `net` | network | input | The network interface (NIC) |
| `wan` / `lan` | network | input / output | The outside and the protected side of a firewall, router or VPN |
| `in` / `out` | http, or the broker's protocol | input / output | The main traffic through a proxy. A broker has only `in`: producers and consumers both connect to it as clients |
| `http`, `ui`, `api` | http | input | The web interface or API of an application |
| `db` | postgres, mysql and others | output | The application's database. One cable |
| `cache` | redis, memcached | output | A cache or session store |
| `store` | s3, http | output | Object storage or a search back end |
| `mq` | kafka, amqp, redis | output | A message stream or queue |
| `repl` / `peer` | the database's or broker's protocol | output | Replication or cluster links with sibling nodes. It always connects to the service input of another module of the same kind |
| `primary` / `bridge` | the service's protocol | output | The server this one copies from, such as a replica's primary or a secondary DNS server's primary, or bridges to, as in MQTT |
| `api` / `query` | http | input / output | A query API, such as Prometheus's, and the dashboard output that reads it. Grafana's `query` connects to Prometheus's `api` |
| `dns` / `fwd` | dns | input / output | DNS queries, and the upstream resolvers a DNS server forwards to |
| `peer` / `routes` | bgp | input / output | BGP sessions a routing daemon accepts and opens, on TCP port 179 |
| `mon` | metrics | output | Where a collector reads metrics, through its `scrape` input. Only on modules whose metrics are text on a port: see [Metrics: the mon output](#metrics-the-mon-output) |
| `audit` | syslog | output | A stream of audit logs, for a log pipeline such as Logstash |

## Examples

```
Web tier            HAProxy            PostgreSQL           Kafka
in   → ● ┌────┐ ● → out   sql → ● ┌────┐ ● → repl   in → ● ┌────┐ ● → peer
net  → ● │    │ ● → mon   net → ● │    │ ● → mon    net → ● │    │ ● → mon
```

Inputs are on the left edge and outputs on the right. `net` is the last input and `mon` the last output.

## Metrics: the `mon` output

Each catalog module describes how its software really serves metrics. The description lives in `packages/module-catalog/src/metrics.ts`, its schema is `ModuleClass.metrics` in `packages/assembly-model/src/schema.ts`, and the [catalog reference](CATALOG.md) sums it up in its Metrics column.

| Field | Says |
|---|---|
| `source` | Who serves them. `native`: the software itself, sometimes after a setting or with a bundled plugin. `exporter`: an add-on, as a separate program, an agent in the runtime, or a plugin installed separately. `agent`: an optional agent in the guest operating system. `platform`: the module runs no program, and Incus reports its numbers. `none` |
| `port`, `path`, `transport` | Where a collector reads them. `portChosen`: the software has no default port, so the module picks one and its runtime must set it. `portBy`: the port depends on a setting, as with InfluxDB 2.7 on 8086 and 3.0 on 8181 |
| `format` | `text`: metrics text a collector reads directly. `json`. `page`: the product's status page. `protocol`: the software's own protocol, such as SNMP, LDAP, FastCGI or MQTT, or pushed metrics. `counters`: readable only inside the instance. `none` |
| `onByDefault`, `localOnly`, `enable` | Whether metrics are served with no setting, whether they answer only on localhost by default, and how to turn them on |
| `auth`, `separateListener`, `health` | The access they need (`none`, `basic`, `token`, `certificate` or `configurable`), whether they have a listener of their own, and a health endpoint |
| `signals`, `confidence`, `note` | The few numbers worth watching. Whether the facts were checked against the project's documentation: `checked`, `partly-checked` or `unverified`. Findings that change how the module is cabled |

These rules hold for every module. `packages/module-catalog/src/metrics.test.ts` checks them.

1. **A module has a `mon` output exactly when a collector can read its metrics as text on a port.** That is, the source is `native` or `exporter`, the format is `text`, and there is a port. Metrics in any other form get no `mon` output: counters inside the instance, the software's own protocol, JSON, a status page, or no metrics at all. Read those through an ordinary cable to the service port, or through an exporter module.
2. **A `mon` cable lets the collector in.** A collector reads metrics; a module does not send them. The network compiler (`compileNetwork`) turns a cable from a module's `mon` output to a collector's `scrape` input into one rule. The rule lets the collector reach the module on the module's metrics port and transport. It never allows the reverse, and never another port. A custom module with no metrics port gets port 9100, the common default, and the plan warns.
3. **Metrics without sign-in stay on the application network.** A `mon` cable opens the port to one collector only. Never publish a metrics port through the gateway. A module whose metrics answer only on localhost by default (`localOnly`) needs the setting in `enable` changed before a collector can read them.
4. **Operating-system modules have no `mon` output.** Incus already reports each instance's CPU, memory, disk and network. For a VM, Incus reads them through its agent in the guest, or reports only what QEMU sees. You can install an agent and add a `mon` output in the inspector.
5. **Modules that run no program** (`gateway`, `network`) take their numbers from Incus and OVN, through Incus's network state and its metrics endpoint. Apelora reads those. A module never reaches the Incus API.
6. **Runtimes do not turn metrics on yet.** Turning on NGINX's status page, for example, needs a configuration file, and runtimes run their images without adding one. Runtimes do not start exporters either. The NATS runtime turns on NATS's monitoring port, 8222, which serves JSON: its metrics text still needs the exporter. The next step is a way for a runtime to add a file or setting when the instance is created, reachable only on the application network.

## Adding a module

1. **Add the class** in `packages/module-catalog/src/classes-extra.ts`. Use the shorthand helpers: `i` for an input, `o` for an output, `mon()` for metrics.
2. **Place it** in its category and subcategory in `packages/module-catalog/src/taxonomy.ts`. The Studio's menu, the catalog reference and the website read that grouping.
3. **Describe its metrics** in `packages/module-catalog/src/metrics.ts`.
4. **Add its icon** in `packages/module-catalog/assets/logos/`, and record where it came from and its licence in `ATTRIBUTION.md`. Or use a `generic-*` icon.
5. **Run `npm test`.** The catalog tests check port placement, icons, settings and the schema.
6. **Run `npm run catalog:doc`** to regenerate the catalog reference.

## Before you rely on it

- The rules on this page are checked by unit tests for every catalog module.
- Metrics facts were checked against each project's own documentation, except where a module says `unverified`.
- Most modules are design-only: see [Deployable modules](CATALOG.md#deployable-modules).
- What is verified, how and when, is in [current state](current-state.md).
