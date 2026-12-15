---
name: topology-validation
description: Implement and test validation of application graphs — port compatibility, cardinality, dependency order, cycles, and host resource constraints. Use when changing connection rules or any check that decides whether an assembly is deployable.
---

# Topology validation

Validation must be one pure, deterministic implementation with identical results in Studio (TS, for instant feedback) and Controller (Rust, authoritative). Share test vectors between them; the Rust result wins.

## Checks (in order)

1. **Schema**: document and every referenced manifest valid.
2. **References**: module ids/versions exist in the catalog.
3. **Ports**: edge joins `out` to `in`; types compatible (exact match or declared adapter); protocol matches.
4. **Cardinality**: required ports connected; max connections respected.
5. **Dependencies**: `requires` satisfied, `conflicts` absent; dependency cycles reported with the cycle path.
6. **Resources**: sum of vCPU/memory/disk fits the target pool; architecture available for every module.
7. **Config**: required properties set; secrets referenced, not inlined.

## What is built

All checks run in TypeScript, in `validateAssembly` (`packages/assembly-model/src/validate.ts`), shared by the canvas, the validation panel and the Properties window. The control plane does not check cables yet; only the Studio's local mode refuses to publish a design with errors.

**Rules that know the software, not only the ports** (`docs/design/connection-rules.md`): a port's type says the protocol; a class's `role` says what it may open. `proxy-output` warns about an output a proxy never opens (a database output on NGINX), cabled or not; it is a warning so that designs saved earlier still publish. A new rule of this kind goes into that note first, with the mistake it prevents, and an existing design must never break silently: warn, and say what to change.

## Output

A list of diagnostics `{ severity: error|warning, code, path, message }`. Stable `code`s, JSON-pointer `path`s, never throw for invalid user input.

## Checklist

- Each new rule has a passing and failing shared fixture
- Messages say what to change, not just what is wrong
- Property tests for graph operations (cycle detection, reachability)
