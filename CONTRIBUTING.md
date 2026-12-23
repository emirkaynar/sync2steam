# Contributing to Sync2Steam

Use the [source map](docs/contributing/source-map.md) to find the feature and adapter for a change.

Sync2Steam is a native Windows app with a headless entry point. For an integration proposal, identify the store, exact launcher versions, the capability and a primary source or sanitized reproducible observation. [Adding a store](docs/contributing/adding-a-store.md)

## Development setup

Target Windows 11 x64 with rustup, the pinned Rust 1.100.0 toolchain for `x86_64-pc-windows-msvc`, Visual Studio Build Tools with Desktop development with C++ and a Windows SDK, and CMake on `PATH`. The workspace has no declared minimum supported Rust version (MSRV). Fetch locked dependencies first. The remaining checks run offline. [Toolchain pin](rust-toolchain.toml)

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo test -p sync2steam-app --no-default-features --locked --offline
cargo build --release --locked --offline -p sync2steam-app
./scripts/package-windows.ps1
```

Use PowerShell 7.3 or newer for packaging. The script validates the extracted executable, writes `target/sync2steam-<version>-windows-x64.zip` and records its SHA-256 hash in `target/SHA256SUMS`. Extract the ZIP to a stable local folder before publishing shortcuts. Steam points to the executable at its original path. Launch the desktop in development with `cargo run --locked -p sync2steam-app`.

The managed-write fixtures use an NTFS volume. When the checkout is on another filesystem, set `SYNC2STEAM_TEST_ROOT` to a writable directory on NTFS before running tests. Windows CI uses the runner's local application data directory. [GitHub runner filesystem change](https://github.com/actions/runner-images/issues/15315)

### Linux and releases

CI also tests the headless workspace on Ubuntu 24.04 x64. The [release checklist](docs/contributing/release-plan.md) covers local Linux commands, version policy, package checks and tag publication. The [workspace manifest](Cargo.toml) supplies the application version. Update the [changelog](CHANGELOG.md) in the same change.

### GPUI browser preview

The development preview runs the desktop GPUI views with fabricated products and a fabricated Steam profile. Open it with `?stores=2` to include GOG and a linked copy for reviewing the badges and Details tabs. Use it to inspect the grid and list, filters, search, selection, Details and dialog layouts at different viewport sizes. The preview never opens a native workspace. It has no store discovery, credentials, artwork downloads, settings persistence, launch, or Steam file operations.

Run these commands from the workspace root. The nightly is used only for the WASM build because GPUI's locked `wasm_thread` dependency needs an unstable feature. The binding generator version matches `Cargo.lock`. The build downloads the pinned IBM Plex Sans font and its SIL Open Font License into the ignored output folder on first use. [GPUI Kit 0.10.0 browser entry point](https://github.com/longbridge/gpui-kit/blob/v0.10.0/crates/story-web/src/lib.rs) · [Upstream WASM toolchain](https://github.com/longbridge/gpui-kit/blob/v0.10.0/crates/story-web/rust-toolchain.toml)

```powershell
rustup toolchain install nightly-2026-10-31 --profile minimal --target wasm32-unknown-unknown
cargo install --root target/web-preview-tools --locked --version '=0.2.130' wasm-bindgen-cli
./scripts/build-web-preview.ps1
python -m http.server 4173 --bind 127.0.0.1 --directory target/web-preview
```

Open [http://127.0.0.1:4173/](http://127.0.0.1:4173/) in a browser with WebGPU or WebGL2 enabled. The loader stays visible until GPUI draws its first frame. If an embedded preview stops producing frames, open the same address in a standalone browser. After editing Rust or the preview HTML, run the build script again and reload the page. Verify Windows input, accessibility, DPI, and actual client integration on the native build.

## Desktop workflow

- **Library** opens in cover grid view. Click a cover or row to open **Details**. The checkbox shows whether the game will appear in the selected Steam profile after Apply. Use arrow keys to move between games, Home or End to jump to the first or last result, Enter to open Details, and Space to toggle the checkbox. **Add results** includes new games below the viewport. **Clear** restores the checkboxes to the current Steam membership. Both views share filters and the toolbar's **Sort** menu.
- **Artwork** displays five slots with a pencil on each image. Import a static PNG in any slot, or use JPEG for portrait, landscape and hero. Save a SteamGridDB key under **Settings → Artwork → API keys**. The key enables downloads unless **Offline artwork mode** is on in Advanced. The key lives in Windows Credential Manager for the current user and appears only when revealed. The library loads visible covers in grid view or icons in list view, reuses disk caches, and prefers exact store IDs. Ambiguous titles can be resolved in Details. Manual artwork choices take priority. [SteamGridDB API](https://www.steamgriddb.com/api/v2)
- **Apply** in Library authorizes the displayed counts against the selected Steam profile. When Steam is open, the app confirms and requests a graceful restart. Disabling the prompt leaves a restart notice in the footer. When Steam is closed, the app leaves it closed.
- **Settings → Steam → Collections** holds the store and aggregate names for the selected profile. The next shortcut Apply publishes their names and membership. Experimental explicit legacy commands remain available to contributors. [Collection contract](.agents/architecture/steam-and-artwork.md#steam-collections)
- **Settings → Background updates** enables scheduled Epic and GOG installation checks for the selected Steam profile. Set the frequency, battery and screen-lock behavior and see when the last check ran. Visual cue consent covers existing owned portraits and heroes. Earlier grants cover grayscale portraits only. [Scheduled artwork](.agents/architecture/steam-and-artwork.md#visual-cues-and-scheduled-artwork)
- **Settings → Advanced → Steam backups** shows up to five updates and a 512 MB budget per Steam profile. One Apply appears as one update. **Details** shows the timestamp, game and artwork counts, and affected file groups. Use **Review rollback** to undo that update and newer ones. Recover an interrupted write before rolling back. The newest update and active recovery are protected from cleanup. Per-profile backups and journals live under `%LOCALAPPDATA%\Sync2Steam\steam\`.

### Refresh and clear artwork

After saving style or content changes, the library can offer to refresh the affected downloaded artwork. **Later** leaves visible artwork to update as you browse when automatic selection is enabled. To start a broader refresh, open **Settings → Advanced → Artwork cache → Refresh downloaded artwork…**. The library footer shows progress and provides **Stop refresh** or **Retry failed**. Manual artwork remains selected.

Use **Use in Steam** in Details to publish the selected image, or accept the preferences offer to refresh matching automatic choices in bounded batches. A live publish requires the selected profile to be active and only handles portraits, landscape covers, heroes and logos. Save changed icons for the next shortcut Apply. Each committed batch remains independently recoverable, while the backup list groups batches from the same update. Rollback and recovery require Steam to be closed. [Live artwork research](.agents/research/steam.md#live-artwork-refresh)

**Clear artwork cache…** offers a size estimate and confirmation. **All games** clears automatic downloads. **Games not added to Steam** preserves cached art for games currently managed across profiles on the configured Steam installation and requires successful verification. Manual choices, imports, and saved game matches are kept. Browsing can download cleared thumbnails again.

Saved full-resolution artwork uses available disk space and reuses identical files. Temporary previews use a separate bounded cache, and publishing large selections still splits work into bounded Steam transactions.

### Artwork request tuning

Open **Settings → Artwork → Advanced** to set the limits. You can also set these environment variables before launch. Valid overrides take precedence over the saved values and appear in Settings.

| Environment variable | Default | Accepted values |
| --- | ---: | --- |
| SYNC2STEAM_SGDB_BATCH_SIZE | 10 | 1–20 IDs per compatible metadata request |
| SYNC2STEAM_SGDB_DOWNLOAD_CONCURRENCY | 3 | 1–8 simultaneous library image downloads |

Use batch size 1 as the comparison run. Larger values are upper bounds. The library sends the visible items it has ready and falls back to single-ID requests for response formats it cannot safely associate with games. Saved settings apply to newly queued requests. Restart the app to read changes to environment variables.

## Headless commands


Run `launch-action <product-id>` with the product ID from `library` to see the Epic URI Sync2Steam would request. This command reads local inputs and exits without activating the URI.

Use the same options with the packaged executable. The headless build prints command help with no arguments. Use isolated paths for write and restore tests.

```powershell
cargo run --locked -p sync2steam-app --no-default-features -- help
cargo run --locked -p sync2steam-app --no-default-features -- library
cargo run --locked -p sync2steam-app --no-default-features -- profiles
```

Use `configure <epic-manifest-directory> <steam-root>` to set paths. Copy IDs from `library` and `profiles` for `preview <profile> <product-id> ...`. Use `managed <profile>` for IDs to pass to `preview-remove`. Apply, remove and restore require confirmation in an interactive terminal. Use `backup <profile>` to list the latest committed backup. See `help` for artwork commands.

## Submitting changes

Work on a topic branch and keep each PR independently reviewable. Describe changes to the user workflow, the relevant milestone, evidence and limitations. Include fixture coverage for implemented inputs and recovery paths. For UI changes, record keyboard, DPI and accessibility evidence where tested.

For a bug report, include app, Windows, Steam and launcher versions, the affected operation, and expected and observed outcomes. Reproduce using an isolated root where possible. Keep real shortcut databases, account records, histories, tokens, cookies and raw HTTP traffic private. Report security-sensitive details privately.

Default tests use temporary directories, mock network responses and fabricated IDs. Live Steam checks require a dedicated Windows user or VM with a disposable profile. Record the license and upstream revision before proposing code reuse. [Engineering and test standards](.agents/standards/engineering.md) · [Project license](LICENSE)
