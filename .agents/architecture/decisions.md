# Architecture and current implementation

Sync2Steam is a Windows-first, on-demand shortcut publisher. Epic and GOG use local evidence and share the Library and Apply workflow. No process needs to stay resident between game sessions. [Verification notes](../testing/acceptance.md)

## Code boundaries

| Package | Responsibility |
| --- | --- |
| [core](../../crates/core/src/lib.rs) | Store-neutral product IDs and independently typed product, installation and account evidence. No filesystem, HTTP, UI or Windows dependency. |
| [stores](../../crates/stores/src) | Built-in store adapters. Epic reads bounded local manifests and launcher-cache records by namespace/item/app identity. GOG combines registry and installation manifests with a read-only Galaxy cache keyed by numeric product ID. |
| [steam](../../crates/steam/src) | Validate a root and numbered profile. Decode and patch the supported VDF layout. Compare managed ownership evidence, render the exact change set and guard Steam writes, artwork changes, backups, restore and interrupted recovery. |
| [app](../../crates/app/src/main.rs) | Routes desktop, CLI and headless launches into feature modules. Each feature owns its operations and presentation. The [source map](../../docs/contributing/source-map.md) identifies their entry points. [Platform bindings](../../crates/app/src/platform) handle Steam registry discovery, credentials, HTTP and launcher activation. |

## Request flow

The desktop [shell](../../crates/app/src/desktop/shell.rs) owns window navigation, focus and job lifecycle. The [library model](../../crates/app/src/library/model.rs) tracks filters and profile-bound selection intent. [Apply](../../crates/app/src/steam_sync/apply_selection.rs) freezes that intent and prepares guarded Steam transactions. [Backup review](../../crates/app/src/backups/review.rs) handles explicit recovery and restore.

Library refresh reads Epic and GOG independently of Steam. A verified manifest outweighs a cached row. After a successful local scan, a cached product without a matching installation record can appear as Not installed. A missing or partial scan can leave gaps. No shortcut is removed because a product disappears. A selected profile is always explicit, using its numeric user folder and optional persona label.

Library Apply freezes selected additions and removals in a profile-bound plan. The app can gracefully restart the confirmed client for this operation. The Steam adapter rejects unsupported formats, stale data, unsafe paths, collisions and unexpected changes to managed files. It preserves unrelated records, backs up touched files and verifies the commit. Artwork uses a separate write scope and never restarts Steam. An opt-in scheduled check can render an existing owned portrait for its verified profile. Startup dispatch uses its opaque local token and current installation evidence to choose between Epic launch and install handoffs. [Steam contract](steam-and-artwork.md)

Provider errors are independent of discovery and local image import. Artwork results are manually selected and validated as static PNG or JPEG before caching. SteamGridDB is disabled unless enabled in Settings, using a key in Windows Credential Manager. API requests use the provider's allowed HTTPS host. Asset downloads do not carry the key. Local paths and profile IDs never go to the provider. The desktop handles local and network jobs outside the rendering path.

## Local state and safety

The current-user state root is `%LOCALAPPDATA%\Sync2Steam`. Files beneath it are private operational data.

| State | Purpose |
| --- | --- |
| `settings.json` | Local Epic and Steam paths, selected profile and offline-artwork preference. |
| `launch/` | Token-to-source bindings for the headless dispatcher. Values are validated locally. |
| `artwork/choices/`, `artwork/cache/` and `artwork/previews/` | Choices per product and slot, content-addressed selected or reusable assets, and bounded provider thumbnails. |
| `steam/<root-digest>-<account>/` | Profile-scoped managed shortcut ledger, write lock, active journal and immutable backup batches under `backups/`. The transaction verifies both Steam and application state after-images. |

Existing profile bindings preserve shortcut identity and the original dispatcher. Keep the executable at its published path. Conflicting after-images stop recovery or latest-backup restore and retain their journal or backup for review. A manual shortcut is available when automatic writing cannot be used. Library Apply can maintain the configured store and aggregate collections during the closed-client shortcut transaction. The adapter checks ownership and preserves manual members. Scheduled portrait updates have a separate write scope.

## Extend and verify

Use the [connector guide](../../docs/contributing/adding-a-store.md) for the next built-in store. Define capability contracts as additional providers need them. Keep matching and cross-store source choice above the store adapters, and leave store-specific parsing and handoff policy inside the relevant connector. The [identity contract](game-identity-and-duplicates.md) covers proposed cross-store behavior.

Code and tests define implemented behavior. Record disputed formats, upstream versions and experimental evidence in the [research directory](../research). Track live Steam reconciliation, launcher behavior, artwork rendering, and clean-machine accessibility and performance in the [verification notes](../testing/acceptance.md).
