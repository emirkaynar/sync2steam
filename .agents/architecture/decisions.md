# Architecture and current implementation

Sync2Steam is a Windows-first, on-demand shortcut publisher. Epic and GOG use local evidence and share the Library and Apply workflow. No process needs to stay resident between game sessions. [Verification notes](../testing/acceptance.md)

## Code boundaries

| Package | Responsibility |
| --- | --- |
| [core](../../crates/core/src/lib.rs) | Store-neutral product IDs and independently typed product, installation and account evidence. No filesystem, HTTP, UI or Windows dependency. |
| [stores](../../crates/stores/src) | Built-in store adapters. Epic reads bounded local manifests and launcher-cache records by namespace/item/app identity. GOG combines registry and installation manifests with a read-only Galaxy cache keyed by numeric product ID. |
| [steam](../../crates/steam/src) | Validate a root and numbered profile. Decode and patch the supported VDF layout. Compare managed ownership evidence, render the exact change set and guard Steam writes, artwork changes, backups, restore and interrupted recovery. |
| [app](../../crates/app/src/main.rs) | Routes desktop, CLI and headless launches into feature modules. Each feature owns its operations and presentation. The [source map](../../docs/contributing/source-map.md) identifies their entry points. [Platform bindings](../../crates/app/src/platform) handle Steam registry discovery, credentials, HTTP and launcher activation. |

## Library names

[Display titles](../../crates/app/src/library/titles.rs) are scoped to the Steam root, profile and store product ID. A linked entry uses its anchor's title regardless of launch preference. Retain each copy's override across unlinking. Search the displayed title and both original names. Keep store evidence, copy matching, artwork lookup and launch identity independent of edits.

The [shared comparison key](../../crates/app/src/library/name_sort.rs) ignores leading English articles, trademark marks and punctuation for primary ordering. Compare digit runs naturally, treat eligible uppercase Roman numerals as sequel numbers and compare terminal edition descriptors after the base title. Preserve exact spelling for display and use stable product IDs to break ties. Keep the rules independent of game names.

Store a pending managed rename alongside the profile override. Review it against the existing shortcut identity and prior title, then update only the name and ownership record through closed-client Apply. An unmanaged rename never selects a game for publication.

## Game actions

The [game menu](../../crates/app/src/library/menu.rs) binds one product to the library snapshot, Steam root and account. [Hidden games](../../crates/app/src/library/hidden.rs) are profile-local display preferences keyed by store product ID. A combined row uses its anchor. Collapsing the group excludes hidden rows from bulk actions and preserves staged intent.

[Per-game artwork](../../crates/app/src/artwork/ui/game_actions.rs) refreshes automatic choices and preserves manual pins. Only explicitly requested, verified shortcut publication can send non-icon slots to Steam. Confirmed local deletion affects the shared workspace cache across profiles. Its [refill setting](../../crates/app/src/artwork/game_cache.rs) prevents automatic repopulation until a new choice or refresh. Keep pending and shared originals, and leave published artwork untouched.

## Request flow

The desktop [shell](../../crates/app/src/desktop/shell.rs) owns window navigation, focus and job lifecycle. The [library model](../../crates/app/src/library/model.rs) tracks filters and profile-bound selection intent. [Apply](../../crates/app/src/steam_sync/apply_selection.rs) freezes that intent and prepares guarded Steam transactions. [Backup review](../../crates/app/src/backups/review.rs) handles explicit recovery and restore.

Library refresh reads Epic and GOG independently of Steam. A verified manifest outweighs a cached row. After a successful local scan, a cached product without a matching installation record can appear as Not installed. A missing or partial scan can leave gaps. No shortcut is removed because a product disappears. A selected profile is always explicit, using its numeric user folder and optional persona label.

Library Apply freezes selected additions and removals in a profile-bound plan. The app can gracefully restart the confirmed client for this operation. The Steam adapter rejects unsupported formats, stale data, unsafe paths, collisions and unexpected changes to managed files. It preserves unrelated records, backs up touched files and verifies the commit. Artwork uses a separate write scope and never restarts Steam. A profile can opt into scheduled visual cue updates for existing owned portraits and heroes. Legacy grants remain limited to grayscale portraits. Startup dispatch uses its opaque local token and current installation evidence to choose between Epic launch and install handoffs. [Steam contract](steam-and-artwork.md)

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

## Direct dependencies

Baseline versions come from `git show 4bd7d82:Cargo.lock`. The table covers direct crates.io dependencies across workspace packages, including development, optional and target-specific entries. The last two columns give the minimum supported Rust version (MSRV) and license declared by the resolved package. Latest stable is the highest non-yanked release without a prerelease suffix in the local crates.io index cache, consulted on 2026-12-17.

| Registry package | Baseline | Latest stable | Resolved | Resolved MSRV | Resolved license |
| --- | --- | --- | --- | --- | --- |
| `base64` | [0.22.1](https://docs.rs/crate/base64/0.22.1/source/Cargo.toml) | [0.23.1](https://crates.io/crates/base64/0.23.1) | 0.23.1 | 1.71 | MIT OR Apache-2.0 |
| `chrono` | [0.4.45](https://docs.rs/crate/chrono/0.4.45/source/Cargo.toml) | [0.4.46](https://crates.io/crates/chrono/0.4.46) | 0.4.46 | 1.62.0 | MIT OR Apache-2.0 |
| `console_error_panic_hook` | [0.1.7](https://docs.rs/crate/console_error_panic_hook/0.1.7/source/Cargo.toml) | [0.1.7](https://crates.io/crates/console_error_panic_hook/0.1.7) | 0.1.7 | Undeclared | Apache-2.0/MIT |
| `crc32fast` | [1.5.5](https://docs.rs/crate/crc32fast/1.5.5/source/Cargo.toml) | [1.5.6](https://crates.io/crates/crc32fast/1.5.6) | 1.5.6 | 1.63 | MIT OR Apache-2.0 |
| `gpui-kit` | [0.10.0](https://docs.rs/crate/gpui-kit/0.10.0/source/Cargo.toml) | [1.0.0](https://crates.io/crates/gpui-kit/1.0.0) | 0.10.0 | Undeclared | Apache-2.0 |
| `image` | [0.25.10](https://docs.rs/crate/image/0.25.10/source/Cargo.toml) | [0.25.10](https://crates.io/crates/image/0.25.10) | 0.25.10 | 1.88.0 | MIT OR Apache-2.0 |
| `keyvalues-parser` | [0.2.4](https://docs.rs/crate/keyvalues-parser/0.2.4/source/Cargo.toml) | [0.2.4](https://crates.io/crates/keyvalues-parser/0.2.4) | 0.2.4 | 1.81.0 | MIT OR Apache-2.0 |
| `raw-window-handle` | [0.6.2](https://docs.rs/crate/raw-window-handle/0.6.2/source/Cargo.toml) | [0.6.2](https://crates.io/crates/raw-window-handle/0.6.2) | 0.6.2 | 1.64 | MIT OR Apache-2.0 OR Zlib |
| `rusqlite` | [0.39.0](https://docs.rs/crate/rusqlite/0.39.0/source/Cargo.toml) | [0.44.0](https://crates.io/crates/rusqlite/0.44.0) | 0.44.0 | 1.89 | MIT |
| `serde` | [1.0.229](https://docs.rs/crate/serde/1.0.229/source/Cargo.toml) | [1.0.230](https://crates.io/crates/serde/1.0.230) | 1.0.230 | 1.71 | MIT OR Apache-2.0 |
| `serde_json` | [1.0.154](https://docs.rs/crate/serde_json/1.0.154/source/Cargo.toml) | [1.0.157](https://crates.io/crates/serde_json/1.0.157) | 1.0.157 | 1.71 | MIT OR Apache-2.0 |
| `sha2` (Steam) | [0.10.9](https://docs.rs/crate/sha2/0.10.9/source/Cargo.toml) | [0.11.3](https://crates.io/crates/sha2/0.11.3) | 0.10.9 | Undeclared | MIT OR Apache-2.0 |
| `sha2` (app) | [0.11.1](https://docs.rs/crate/sha2/0.11.1/source/Cargo.toml) | [0.11.3](https://crates.io/crates/sha2/0.11.3) | 0.11.3 | 1.88 | MIT OR Apache-2.0 |
| `tempfile` | [3.27.0](https://docs.rs/crate/tempfile/3.27.0/source/Cargo.toml) | [3.27.0](https://crates.io/crates/tempfile/3.27.0) | 3.27.0 | 1.63 | MIT OR Apache-2.0 |
| `unicode-normalization` | [0.1.26](https://docs.rs/crate/unicode-normalization/0.1.26/source/Cargo.toml) | [0.1.26](https://crates.io/crates/unicode-normalization/0.1.26) | 0.1.26 | 1.36 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `url` | [2.5.9](https://docs.rs/crate/url/2.5.9/source/Cargo.toml) | [2.5.9](https://crates.io/crates/url/2.5.9) | 2.5.9 | 1.63 | MIT OR Apache-2.0 |
| `wasm-bindgen` | [0.2.130](https://docs.rs/crate/wasm-bindgen/0.2.130/source/Cargo.toml) | [0.2.130](https://crates.io/crates/wasm-bindgen/0.2.130) | 0.2.130 | 1.81 | MIT OR Apache-2.0 |
| `windows` | [0.62.2](https://docs.rs/crate/windows/0.62.2/source/Cargo.toml) | [0.101.0](https://crates.io/crates/windows/0.101.0) | 0.62.2 | 1.82 | MIT OR Apache-2.0 |
| `windows-sys` (app and stores) | [0.61.2](https://docs.rs/crate/windows-sys/0.61.2/source/Cargo.toml) | [0.101.0](https://crates.io/crates/windows-sys/0.101.0) | 0.101.0 | 1.85 | MIT OR Apache-2.0 |
| `windows-sys` (Steam) | [0.61.2](https://docs.rs/crate/windows-sys/0.61.2/source/Cargo.toml) | [0.101.0](https://crates.io/crates/windows-sys/0.101.0) | 0.61.2 | 1.71 | MIT OR Apache-2.0 |

The app pins `gpui-kit = "=0.10.0"`. Kit pins the aliases `gpui` → `gpui-pre`, `gpui_macros` → `gpui-pre-macros`, `gpui_platform` → `gpui-pre-platform` and `gpui_web` → `gpui-pre-web` to `=0.3.12`. The platform crate pins `gpui_windows` → `gpui-pre-windows` to `=0.3.12`. The lockfile resolves `gpui-base`, `gpui-component`, `gpui-component-macros` and `gpui-kit-assets` to `0.10.0`. The WASM assets crate aliases `gpui-pre-reqwest` 0.12.15 as `reqwest`. All registry packages come from crates.io. [Kit manifest](https://docs.rs/crate/gpui-kit/0.10.0/source/Cargo.toml) · [Platform manifest](https://docs.rs/crate/gpui-pre-platform/0.3.12/source/Cargo.toml)

The Windows x64 MSVC development toolchain is pinned to Rust 1.100.0. The workspace has no declared MSRV. [Development setup](../../CONTRIBUTING.md#development-setup)

The resolved column records the Windows release built at `ce83bdb`. The three local path dependencies (core, stores and Steam) inherit the [workspace version and MIT license](../../Cargo.toml) alongside the app. The WASM entries describe the lockfile only. The Windows release uses bundled SQLite 3.55.0 with hooks. Direct base64 users enable the standard engine without the new default SIMD feature.

Version-only compiler probes found four migration boundaries. Kit 1.0 returns a task when opening a window, Windows 0.101 changes BSTR formatting, the raw Windows bindings change the Steam file disposition flag to a byte, and SHA-2 0.11 drops lower-hex formatting on the digest array used by Steam. Keep those call sites on the versions above until each migration can be tested. [Kit changes](https://github.com/longbridge/gpui-kit/releases/tag/v1.0.0) · [Windows changes](https://github.com/microsoft/windows-rs/releases/tag/101) · [SHA-2 changelog](https://docs.rs/crate/sha2/0.11.3/source/CHANGELOG.md)

The [Windows CI audit](../../.github/workflows/ci.yml) checks the locked, non-development graph with Cargo Deny 0.22.0. The [reviewed policy](../../deny.toml) allows MPL-2.0 specifically for `option-ext` 0.2.0 in the host-side `rust-embed` procedural macro chain. The [Chrono maintenance advisory](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) applies to both the app and GPUI. It has a single advisory exception pending an upstream migration. Review it on GPUI upgrades. The [notice generator](../../scripts/write-third-party-notices.ps1) separates normal from build-only dependencies and includes the GPUI icon and Rust library notices.

## Extend and verify

Use the [connector guide](../../docs/contributing/adding-a-store.md) for the next built-in store. Define capability contracts as additional providers need them. Keep matching and cross-store source choice above the store adapters, and leave store-specific parsing and handoff policy inside the relevant connector. The [identity contract](game-identity-and-duplicates.md) covers proposed cross-store behavior.

Code and tests define implemented behavior. Record disputed formats, upstream versions and experimental evidence in the [research directory](../research). Track live Steam reconciliation, launcher behavior, artwork rendering, and clean-machine accessibility and performance in the [verification notes](../testing/acceptance.md).
