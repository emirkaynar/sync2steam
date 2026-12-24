# Working on Sync2Steam

Sync2Steam publishes selected games from local stores as Steam shortcuts. Find the owning module in the [source map](docs/contributing/source-map.md). Check the [architecture](.agents/architecture/decisions.md) and [verification notes](.agents/testing/acceptance.md). Keep presentation and headless operations with the feature that owns them.

- Steam shortcuts, launch and artwork · [Steam contract](.agents/architecture/steam-and-artwork.md)
- Stores · [Adding a connector](docs/contributing/adding-a-store.md)
- Identity and duplicates · [Identity contract](.agents/architecture/game-identity-and-duplicates.md) and [fixtures](.agents/testing/duplicate-fixtures.md)
- Desktop · [UI standards](.agents/standards/ui.md)
- Code, security and testing · [Engineering standards](.agents/standards/engineering.md)

Keep temporary plans, scratch files and test artifacts under `target/`. Record durable project guidance, decisions and verification notes in the relevant Markdown files under `.agents/`.

Use the pinned Windows x64 MSVC [development setup](CONTRIBUTING.md#development-setup).

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo test -p sync2steam-app --no-default-features --locked --offline
cargo build --release --locked --offline -p sync2steam-app
./scripts/package-windows.ps1
```

Verify the normal entry point and record acceptance evidence in the verification notes. For documentation, check links and consistency.

Keep ownership, installation, native Steam apps and managed shortcuts distinct. Only the Steam adapter writes managed files. Bind writes to the authorized plan and profile. Require backups, verification and conflict-aware recovery. With Steam open, allow only explicitly authorized portrait, landscape, hero or logo publication for verified shortcuts in the active profile. Opt-in scheduled checks may refresh existing owned portraits and heroes under fresh evidence and revocable profile-specific visual cue consent. Older grants cover grayscale portraits only. Scheduled checks cannot create or remove slots. Icons, shortcut data, collections, restore and recovery require Steam to be closed. Test with fabricated records and synthetic roots. Use a separately authorized disposable client for compatibility claims.

When sources conflict, pause the affected operation and record the competing evidence, versions and smallest safe experiment on its research page. Continue independent work. Ask the maintainer about scope changes, real account access or actions that could affect user data. Keep the core headless-capable and the UI native. Avoid secrets in logs, Steam login or patches, resident services, telemetry and hidden autostart.
