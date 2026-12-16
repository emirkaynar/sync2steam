# Adding a store integration

Connectors are built-in Rust modules under [crates/stores/src](../../crates/stores/src). The first example is [Epic](../../crates/stores/src/epic.rs). Its scan reads local inputs and returns products and warnings. The same connector resolves the current launch or library handoff. Keep discovery, account access and action support independent.

## Add local discovery

1. Record pinned provider documentation or sanitized source observations, tested launcher/OS versions and the smallest supported capability. Confirm the license before reusing upstream code. [Store research](../../.agents/research/stores.md)
2. Add the connector under `crates/stores/src` and export it from [lib.rs](../../crates/stores/src/lib.rs). Accept an explicit path or other narrow scan scope. Validate local paths and input bounds. Return valid rows and actionable diagnostics when a source is incomplete.
3. Use the shared types in [crates/core](../../crates/core/src/lib.rs). Construct `StoreProductId` using a stable store namespace and validated upstream identifiers. Return installation state, evidence of that state and account access separately. Never infer access from a title, a manifest or a catalog hint.
4. Wire the connector into [library scan](../../crates/app/src/library/scan.rs). The Epic MVP calls one built-in adapter directly. Move the wiring to a common capability boundary when adding a second store. Keep cross-store matches and manual decisions in the coordinator. Keep Steam destinations, file formats and writes in [crates/steam](../../crates/steam/src).
5. Exercise discovery and preview through the regular desktop and headless entry points using fabricated records and temporary roots. Include malformed rows, changed titles, distinct editions, missing paths and a partial scan. Live client checks are separate and use a disposable account. [Engineering standards](../../.agents/standards/engineering.md)

## Resolve launch and account access independently

If SteamGridDB supports the store, supply its platform route and exact external ID through the [store artwork lookup](../../crates/stores/src/lib.rs). Verify the ID type with source evidence and add a fixture. The artwork coordinator owns batching, title search and image downloads. A connector without a supported route can still use the title fallback.

Use a typed action that revalidates local evidence when invoked. An executable action carries an absolute path and explicit arguments and working directory. A URI action constructs an allowlisted route from encoded IDs. Keep command strings and arbitrary schemes out of the action. Report the requested handoff separately from launcher completion.

Add inventory only when the store supports account-wide access for this application. Hold credentials in the OS credential store, scope observations to the connection, and handle expiry, partial results and duplicate pages. A failed scan leaves known local state separate from fresh evidence. [Identity contract](../../.agents/architecture/game-identity-and-duplicates.md)
