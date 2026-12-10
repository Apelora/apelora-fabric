# Runtime providers

This page explains how a design stays independent of the system that runs it, and how to add another one. Read it before you add a field to the design model, or a new design target.

A *runtime provider* is the system that runs modules. Today it is **Incus** ([ADR 0001](../adr/0001-incus-first.md)). Another provider, such as **VMware**, may come later. So a design says *what* runs and how it is connected. *How* one provider runs a module belongs to the module class, with the two exceptions in rule 1. ADR 0001 already puts the provider behind an adapter in the control plane. This page is the design-time half of that boundary.

## Rules

| Rule | Detail |
|---|---|
| 1. The design stays neutral | Ports, cables, link tags, zones and components carry nothing specific to a provider. Two fields do, on purpose. A module class's `runtime` names its instance kind (`incus-system-container`, `incus-oci-container` or `incus-vm`) and its images. It also travels in documents that embed their own classes (`catalog.classes`). A module's `liveMigration` becomes Incus's `migration.stateful`. Another provider would add its own runtime kinds, and decide what moving while running means for it. Do not add other provider-specific fields to modules |
| 2. One optional field chooses the target | `spec.target.platform` is `incus` or `vmware`. When it is absent, the target is Incus, so existing files do not change. Exports and share links keep it. A file saved with the retired target `xen` reads as Incus |
| 3. Provider facts live in one table | `PLATFORM_INFO` in `packages/assembly-model/src/platforms.ts` holds each provider's name, status, guest agent, disk formats, network card models, packaging and design limits. The interface reads that table. It never checks a provider's name anywhere else |
| 4. Status is honest | `supported` means a target you can deploy to. `planned` means the design can be carried over, but no adapter exists. Validation warns about a planned target (`platform-planned`): the design cannot be deployed yet |
| 5. Design limits are hints | The CPU and memory limits in the table are not the hosts' limits. Real limits come from the hosts, once the control plane reports them |

## Providers

| Provider | Status | What runs a module |
|---|---|---|
| Incus | `supported` | A system container by default, an OCI container or a virtual machine where needed, on a cluster of Linux servers |
| VMware | `planned` | Virtual machines, from the same designs. Design only: there is no adapter |

## Adding a provider

1. **Add its id** to `PLATFORMS` in `packages/assembly-model/src/constants.ts`.
2. **Add its entry** to `PLATFORM_INFO` in `packages/assembly-model/src/platforms.ts`.
3. **Regenerate the schemas** with `npm run schema`, and add a test next to the existing platform tests.
4. **Later, write the adapter** behind the control plane's provider traits in `crates/domain`. The Studio does not change.

## Before you rely on it

- Only Incus can be deployed to. Choosing VMware changes the design's target, and validation then warns that it cannot be deployed.
- What is verified, how and when, is in [current state](current-state.md).

Trademarks belong to their owners. This project is not affiliated with them.
