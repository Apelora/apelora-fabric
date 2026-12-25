# Component model

This page explains the ideas Apelora's module and assembly model is built on: classes and placed modules, typed terminals, links, composition and setup values. It also says how we keep the model and its implementation original. It is for administrators and advanced users who build or review designs, and for contributors. Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- A module class is a reusable definition. Each module placed on the canvas is one use of it, with its own copy of ports and settings.
- Links connect one output terminal to one input terminal. They are logical, so a design never names a host, an address or a storage identifier.
- Modules can be grouped into components, and components can contain components.
- Designs and custom classes travel as self-contained files that are checked as a whole before they are accepted.
- The names, schema, artwork and wording are our own. We build from general ideas, never from another product's material.

## 1. From a class to running instances

```mermaid
flowchart LR
  C["Module class<br/>ports, resources, defaults,<br/>optional runtime"] -->|"placed on the canvas"| M1["Module web<br/>own ports and settings"]
  C -->|"placed again"| M2["Module admin<br/>own ports and settings"]
  M1 -->|"deployed, 3 replicas"| I1["Incus instances<br/>shop-web, shop-web-r2,<br/>shop-web-r3"]
  M2 -->|"deployed"| I2["Incus instance<br/>shop-admin"]
```

A **module class** is a manifest: its ports, resources, defaults and, optionally, a runtime with an image and an instance kind. A class can be placed on the canvas many times. Each **placed module** (`ModuleInstance` in the model) carries its own copy of the ports and settings.

A placed module is not an Incus instance. When it is deployed it becomes one Incus instance per replica ([platform architecture §4.1](PLATFORM-ARCHITECTURE.md#41-from-an-application-to-running-instances)).

## 2. Concepts

These are general, long-established ideas from component-based design and infrastructure as code.

| Concept | In Apelora |
|---|---|
| **Class and instance** | A module class is placed many times. Each placed module has its own ports and settings (§1). |
| **Typed terminals** | Ports have a direction: inputs on the left, outputs on the right. Each has a name and a type, such as `http` or `postgres`. Each also has a multiplicity and is either required or optional. The canvas shows short names. The tooltip shows the full text. |
| **Point-to-point logical links** | A link connects one output terminal to one input terminal. Links work at the protocol level. They are not IP addresses or hosts. The platform decides how to realise them on the network. Once deployed, each link becomes an access rule on the application's OVN network, and a service address where one is needed. |
| **Hardware independence** | Assemblies hold no hosts, IP addresses or storage identifiers. They hold only resource *requests*. The schema enforces this. |
| **Custom components** | People define their own module classes in the Module Designer: name, icon, ports, resources. They can also turn a configured module into a class. Exported assemblies embed the custom classes they use, so each file is self-contained. |
| **Hierarchical composition** | A selection of modules can be packaged as a class with `composition`. The class's exposed ports map to terminals inside it. Its `net` terminal maps to every network interface inside. Components can contain components. People can group, ungroup, export and import them. |
| **Network interface** | Every module has a `net` terminal: a network interface (NIC). It plugs into a network or a network module. Left unplugged, it uses the default network. |
| **Link tags** | Terminals that share a name are linked without a drawn cable. |
| **Setup parameters** | Some values are given per module when an application is deployed. A class marks such a field `supply: "deploy"`, and the deploy step asks for it. A name or a public address is sent as `environment.SETUP_*`. A credential is asked for by the name of a secret. A runtime that uses it says which file its image reads, and the value arrives as that file ([ADR 0033](../adr/0033-application-secrets-are-sealed-and-arrive-as-files.md)). Where a runtime does not, only the name is sent, in `environment.SECRET_*`. Every secret reference in the catalog is asked this way. So are the gateway's public name, the web servers' names and the Linux base hostname. |
| **Volumes and resource budgets** | Each module can have persistent volumes, from its class's defaults or set in the Studio. Stateless classes cannot have them. Each module also has resources. An application can set a minimum and a maximum for vCPU and memory. A design is refused when its modules, counted once per replica, fall outside that range. |
| **Catalog sharing** | An application is a `.assembly.json` file. Custom module classes are a `.catalog.json` file (`ModuleCatalog`). Both carry `fabric.apelora/v1alpha1` and use sorted keys. A file that does not match the schema is refused as a whole. Importing an application also brings in the custom classes it uses. A catalog file cannot replace a built-in class. |

## 3. What "original" means here

- Our names, schema (`fabric.apelora/v1alpha1`), manifests, icons, layout and visual language are our own. Terminals are drawn as rings, and a cable ends in a ring with a centre dot; both are designed for this project.
- We do not copy another product's source, artwork, screenshots, documentation text, file formats, class names or manifests. We do not store third-party documents in this repository.
- Behaviour that is common knowledge is implemented from first principles: a drag-and-drop canvas, typed ports, undo and redo, import and export.

## 4. Clean-room practice

1. Write requirements in our own words from general concepts, as this page does. Do not paste or summarise third-party documents into the repository.
2. Design the data model and the UI ourselves. Record significant decisions as ADRs in `docs/adr/`.
3. Keep a short provenance note, with origin and licence, for any asset or snippet from elsewhere. Logos follow `packages/module-catalog/assets/logos/ATTRIBUTION.md`.
4. Before the first public release, obtain a **freedom-to-operate review by qualified counsel** that covers patents and trademarks. This repository's engineering notes are not legal advice. Patent status must be checked by counsel, not assumed.
5. Keep the architecture modular, so that any one mechanism can be replaced if a concern is raised.

## Status

Everything in §2 is built. Two parts are not:

- a view that opens a component to show the modules inside it;
- deploying a component: today a component stays in the design, and a later version deploys its parts.

[Current state](current-state.md) lists what is built and how it was tested.

## Related

- [ADR 0006: modules](../adr/0006-modules.md)
- [Module ports](MODULE-PORTS.md)
- [Module catalog](CATALOG.md)
