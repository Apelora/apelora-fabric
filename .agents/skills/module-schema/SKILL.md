---
name: module-schema
description: Define or change Apelora module manifests — typed ports, resource envelopes, architectures, and configuration properties. Use when adding or editing a module definition, the manifest JSON Schema, or the shared TypeScript/Rust types generated from it.
---

# Module schema

The manifest is the contract shared by Studio (TypeScript), Controller and Node (Rust), and the Catalog. Change it deliberately.

## Manifest shape

- `id` (stable, kebab-case), `version` (semver), `name`, `category`, `logo` (local SVG path)
- `architectures`: subset of `x86_64`, `aarch64`
- `image`: reference plus digest; never a mutable tag alone
- `resources`: `{ vcpus, memory_mib, disk_gib }` with `min` and `recommended`
- `ports[]`: `{ id, direction: in|out, protocol, type, cardinality, required }`
- `properties[]`: typed config (`string|int|bool|enum|secret`), default, validation, `secret` values never inlined
- `requires` / `conflicts`: other module ids or capabilities

## Rules

1. One JSON Schema file is the source of truth; generate TS types and Rust structs from it. Do not hand-edit generated code.
2. Port `type` is a namespaced identifier (e.g. `net.tcp/http`, `storage.volume/block`). Compatibility is defined in `topology-validation`, not here.
3. Additive changes bump minor; removals or meaning changes bump major and need a migration note.
4. Unknown fields are rejected, not ignored.
5. Add a valid and an invalid fixture for every new field.

## Checklist

- Schema updated, generated types regenerated
- Fixtures and schema tests pass
- Existing catalog entries still validate
- `docs/` updated if the shape changed

## Role

A class may set `role` (`MODULE_ROLES` in `packages/assembly-model/src/constants.ts`: `proxy`, `runtime`). It is optional and decides which connections the class may open: a `proxy` only forwards and reports (`PROXY_OUTPUT_TYPES`), and an output of another type on one is the `proxy-output` warning. The built-in classes get theirs from `packages/module-catalog/src/roles.ts`. More roles and per-port capabilities are planned in `docs/design/connection-rules.md`; add them there first.

## Configuration properties

Classes may declare `properties` (typed fields: string, int, bool, enum, secret; default, required, min/max, options, group, description). Instances store only overrides in `config`. `secret` fields hold a reference name, never the secret; an OCI runtime's `secrets` map says which file its image reads the value from (ADR 0033). Property ids are stable identifiers; never derive them again from a renamed label. Validation lives in `packages/assembly-model/src/config.ts`.

## Metrics

A class may declare `metrics` (`MetricsSchema`): `source` (native, exporter, agent, platform, none), `port` (with `portChosen` when the class picks it, `portBy` {property, ports} when an enum setting such as the version decides it, `transport` udp when not TCP), `path`, `format` (text, json, page, protocol, counters, none), `onByDefault`, `localOnly`, `enable`, `auth` (none, basic, token, certificate, configurable), `separateListener`, `health` {port, path}, `signals` (≤ 8 short phrases), `confidence` (checked, partly-checked, unverified), `note`. Helpers in `packages/assembly-model/src/metrics.ts`: `readableMetrics` (decides whether the class offers a `mon` output), `metricsEndpoint(cls, config)` (the port the network compiler opens), `metricsProblems`. Pure data: it changes no instance request. No Rust type mirrors it (the API receives compiled connections, not class manifests).

## Volumes

A class's runtime may declare default `volumes` (`{ name, sizeMiB, path }`: name lowercase, at most 16; size 64 MiB–4 TiB; absolute mount path without `.` or `..`; names and paths unique; at most four). A module's own `volumes` replace them (an empty list means none). Stateless classes cannot have volumes: `instanceRequestFor` refuses them. Designs never name a pool; the control plane maps the `data-local` class to `APELORA_VOLUME_POOL`. Design and verified Incus behaviour: `docs/architecture/STORAGE.md`.
