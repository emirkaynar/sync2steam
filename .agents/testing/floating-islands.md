# Floating islands verification

## 2026-12-19 — permanent Details and adjustable covers

The Windows x64 build uses Rust 1.100.0, GPUI Kit 0.10.0 and gpui-pre 0.3.12. The [UI standard](../standards/ui.md) now allows OS-controlled materials and specifies a single layout. The December 17 results below describe the earlier build.

- Locked offline fetch, formatting, strict workspace Clippy, 248 workspace tests, 105 headless app tests, release build and packaging passed. One interactive Windows fixture was ignored by the suite and run separately. The extracted executable matched the build and returned 0 for `help`. EXE 39,076,352 bytes, ZIP 14,816,154 bytes. EXE SHA-256 `6E658D435526384C2561221CAD807A1A06270AF3032BBB6E179CA50308007CAE`.
- The fixture used fabricated games and in-memory preferences. Unit tests cover loading old settings and serializing the five size choices with all three materials. The production Save action uses the existing settings file. Cancel discarded an Acrylic and Extra large draft. Reopening showed Mica and Default. Windows UI Automation identified all three material buttons and the Cover size slider. No live profile was used.
- Keyboard Save switched DWM backdrop types from 2 (Mica) to 4 (Mica Alt), 3 (Acrylic) and back to 2 in one window. With DirectComposition disabled and Acrylic selected, the result was 1 (none). DWM acceptance does not measure the perceived blur. No changes to system policy, wallpaper or display settings.
- A resize request for 900 × 600 stopped at a 1040 × 600 client. Details remained 364 logical px. The first 897 × 258 physical px sample at (48, 164) in the results was identical through End, Enter, Escape (`1B4D4D2B7AE5BC…`). The larger 900 × 676 sample matched before opening and after closing (`01C82BB3988067…`). At minimum width, Compact, Default and Extra large yielded five, four and three columns. The linked game showed Epic and GOG in both layouts.
- Local captures in `target/qa2/` cover both themes at 1040 × 600 and 1280 × 800, with 150% native scaling and 100%, 125% and 200% simulated client scaling. The 200% wide client was capped at 1280 × 705. Separate oversized test windows at simulated 100% produced full 2560 × 1440 and 3840 × 2160 clients with 2,000 items and 13 and 21 columns. Windows rendered the off-screen regions for the captures. Physical mixed monitors, system text scaling, bright and dark wallpapers, Contrast Themes, transparency disabled in Settings, power saver and Narrator remain unverified.
- The normal and muted text tests composite each layer over black and white at the configured alpha and require 4.5:1. These tests do not establish complete WCAG conformance.
- The debug scroll protocol below recorded median / p95 / maximum of 35.26 / 41.20 / 45.42 ms for 24 games and 37.10 / 44.58 / 48.45 ms for 2,000, with extents of 728 and 110,801 logical px. Both median intervals increased since December 17. These are single runs with shared artwork and different geometry. They do not isolate a cause or measure release frame presentation.

### Overlay and caption checks

The isolated fixture under `target/polish/` showed opaque Filters, Sort and Settings and a translucent scrim. The opacity test requires 100% dialog and popover fills in light and dark themes, with and without the OS material. Captions aligned with the leading cover edge and the focus outline ended above the caption. With the toolbar search field at 148 logical px, the focused chip and both ring strokes fit inside the minimum-width strip. Delete moved focus from Unmanaged to Not installed.

With an empty summary, Tab from the grid landed on the status pill. F6 reached Close for an open game, and Tab moved to Artwork and then the first pencil. With twelve pending changes, F6 reached the first Undo button. Page Down scrolled to the last change and Page Up returned to the summary. Paging can scroll the focused button out of view. The offline fixture showed the provider availability message. The title-only matched state was checked in source.

## 2026-12-17 — earlier implementation

Windows 11 x64 build 26300, Ryzen 7 6800HS, Rust 1.100.0 MSVC, GPUI Kit 0.10.0 and gpui-pre 0.3.12. See the [pinned capability review](../research/gpui.md) and [dependency inventory](../architecture/decisions.md#direct-dependencies). Tests used disposable NTFS roots. The window captures use a debug-only native test with fabricated titles and shared art. The normal package is the production application and does not support fixture mode.

### Earlier evidence

- Formatting, locked strict all-target workspace Clippy, 239 workspace tests, 103 headless tests, locked release and packaging passed. The ignored Windows test was run separately. The extracted executable matched the build, printed usage for `help` and exited 0. EXE 39,096,832 bytes, ZIP 14,821,068 bytes. EXE SHA-256 `58E03B0982232D796A182BE3236650DFAAB4FC237C85F9DF50EAB0F64D58DFBE`.
- The local capture index is `target/qa/screenshots.html`. The ignored outputs are not versioned. PNGs cover both themes at 900 × 600 and 1280 × 800 logical px. The 200% wide client was constrained to 1280 × 705. Native display scale was 150%. GPUI logged 1.0, 1.25 and 2.0 in response to simulated Windows DPI messages. These do not exercise monitor movement or OS text scaling.
- Windows reported DWM system backdrop type 2 for Mica, 4 for Mica Alt, and 1 after choosing Solid or disabling DirectComposition for the fixture. The inactive captures show rounded islands with clear separation, especially in light mode. They cannot demonstrate the foreground tint or its dependence on wallpaper. No system settings or wallpapers were changed.
- End → Enter → Escape left unaffected card pixels identical. At 1280 px, the 1240 × 531 physical pixel sample at (48, 173) hashed to `de71f481…` in all three captures. At 1040 px the 900 × 265 sample at (48, 159) matched at `26e6f77d…`. The larger library rectangles also matched before opening and after closing at each width. The grid had five and three fixed 144 × 216 covers per row respectively. The last focused row cleared the footer. Layout and roving tests cover width, tracks, offset clamping, identity fallback and reversible region order.
- The view toggle's 62 × 73 physical pixel sample at (1086, 65) matched at `b9d5ad10…` after keyboard focus and pointer moves over both results and toolbar. A press changed the hash to `eb984e15…`. The next Tab showed a ring on List. The modality test isolates two windows. The rendering tests use inactive native window messages, so foreground hover, touch and outside-window movement remain manual cases.
- Windows UI Automation exposed named Edit, ToolBar, Button, CheckBox, DataGrid, ListItem, Undo and StatusBar nodes and disabled Apply. TogglePattern returned On for Grid and a checked game and Off for a staged removal. Only rendered virtual children were exposed. The 2,000-game snapshot had 66 UIA descendants. The raw local evidence is `target/qa/uia*.txt`. No Narrator or Accessibility Insights verification. Status has a role and label. The locked builder lacks a live-region property. Evaluate Kit's newer live regions and check announcements and virtual navigation with Narrator before claiming speech support.
- Automated contrast checks cover normal and muted theme text at 4.5:1, accent contrast, the black/white ring pair across 256 gray levels, and example system color pairs. Opaque backgrounds isolate the tested labels from wallpaper and cover luminance. No claim of complete WCAG conformance. Actual contrast themes, reduced-motion settings, disabled transparency, bright and dark wallpaper, larger text, all built-in component popups, jagged edges in foreground and native screen-reader behavior still need testing.

### Keyboard observations

1. Search opened focused. Typing `be` narrowed the fixture to two games. Backspacing restored the results. Tab reached Filters. Enter opened it and Tab wrapped among choices. Space toggled GOG. Escape returned to Filters. The 1040 px check combined three filters, traversed the scrolling chips, removed them with Backspace, Delete and Enter, and finished at Filters. Sort wrapped on Tab. Escape restored Sort.
2. Tab continued through Grid, List, Refresh, Settings and the single results stop. Fixture refresh left focus on Refresh. Settings opened on Appearance and wrapped within the dialog. Escape returned to the gear. The Material choice changed the actual DWM attribute. Both Tab and F6 were exercised. Shift+Tab, Shift+F6, Ctrl+F, Ctrl+K and slash were not driven by the native harness.
3. Arrows and Space staged three additions. The ring remained on the current game. Enter opened Details in place. Tab reached Close and Artwork, Right selected Stores, and Escape returned to results. F6 reached the summary. Undo returned to its containing panel. F6 again reached status. Clear restored status and the count reverted to 24 games. The fixture intentionally lacks a writable workspace. Apply was disabled. The handler targets status before initiating the existing workflow. No live Apply, restart dialog, system profile or recovery walkthrough was performed.
4. The narrow overlay opened over the library at 900 × 600 and dismissed with Escape. Forward trapping was observed on Settings and both toolbar panels. Reverse and narrow-overlay traversal, application-owned versus Kit-owned popup styling, foreground tooltips, linked-copy editing, live sync and action states during exclusive jobs remain manual checks.

### Scroll sample

The debug fixture moved the scroll offset 48 logical px per GPUI callback, bouncing at the end. The first interval was discarded. Each run recorded 180 callback intervals at 1280 × 800, 150%, light mode. Shared synthetic covers stay resident. The first trial evicted fixture-only images that could not be reloaded. The test now skips the production artwork queue for this in-memory fixture. Measurements below are from the corrected fixture.

| Fabricated games | Median | p95 | Maximum | Scroll extent |
| --- | ---: | ---: | ---: | ---: |
| 24 | 34.25 ms | 38.15 ms | 46.01 ms | 695 px |
| 2,000 | 34.83 ms | 39.71 ms | 41.83 ms | 108,135 px |

These inactive debug callback samples include scheduling and CPU work. They do not establish display frame times or meet the evidentiary requirements of the [release performance protocol](../standards/ui.md#performance-protocol). There was no old-UI inspection, live inventory run, WPR or PresentMon trace, or isolated before/after measurement.

## Source guide

All Rust paths below are relative to `crates/app/src`.

| Files | Responsibility |
| --- | --- |
| `desktop.rs` | Native host, system title bar, minimum size, control assets and isolated test entry point |
| `desktop/shell.rs` | Island geometry, focus regions, keyboard dispatch, modal and permanent two-island layout |
| `desktop/design.rs` | Window-scoped input state, hints, rings, shadows, surface tokens and contrast tests |
| `desktop/appearance.rs` | Kit palette mapping, system contrast colors and chrome opacity |
| `desktop/material.rs` | Mica, Mica Alt and Acrylic requests, system eligibility, DWM readback and opaque fallback |
| `desktop/controls.rs` | Shared button and switch styling for secondary views |
| `desktop/footer_status.rs` | Status resolution and expiration, independent of rendering |
| `desktop/pills.rs` | Status, action availability, action menu and return focus |
| `desktop/notices.rs` | Rounded notice surfaces and actions |
| `desktop/fixture.rs` | Test-only Windows scale simulation and scroll sampling |
| `library/session.rs` | Accepted-scan metadata and isolated test startup/refresh |
| `library/session/fixture.rs` | Synthetic inventories, themes and shared art |
| `library/toolbar.rs` | Search, removable chips, view toggle, sync and Settings triggers |
| `library/toolbar/popover.rs` | Filter and sort surfaces, choice semantics and focus containment |
| `library/view.rs` | Virtual rows, product cursor, keyboard movement, offsets, card names and checkboxes |
| `library/grid.rs` | Responsive cover tracks, loading states, captions and markers |
| `library/list.rs` | Aligned virtual rows and status labels |
| `library/store_badges.rs` | Linked store badges, color tokens and reset button |
| `library/copies_ui.rs` | Stores tab and linked-copy controls |
| `artwork/ui/details.rs` | Summary, pending changes, Undo, artwork slots and tab focus |
| `artwork/ui/details/gallery.rs` | Candidate gallery controls |
| `artwork/ui/details/match_picker.rs` | Matching controls |
| `artwork/ui/details/preview.rs` | Rounded preview and close action |
| `artwork/ui/preferences.rs` | Artwork preference controls |
| `artwork/ui/viewport.rs` | Debug fixture image seeding and isolation from the production eviction path |
| `settings/mod.rs` | Saved window material and preferred cover size, legacy defaults and round-trip tests |
| `settings/dialog.rs` | Modal, category buttons, appearance choices and draft handling |
| `settings/cover_size.rs` | Five-position slider and keyboard focus |
| `artwork/publication_ui.rs` | Removed the obsolete overlay progress renderer. The footer still reads the publication state. |
| `settings/artwork_key.rs` | Key entry controls |
| `settings/artwork_panel.rs` | Artwork setting groups |
| `background_updates/settings_panel.rs` | Scheduled-check presentation |
| `backups/view.rs` | Backup entries and actions |
| `backups/review/dialog.rs` | Review dialog controls |
| `steam_sync/shortcut_restart.rs` | Restart prompt render scope and buttons |
| `.agents/research/gpui.md` (repository root) | Pinned source, capabilities and migration decision |
| `.agents/testing/acceptance.md` and this note (repository root) | Verification evidence, reproduction and limitations |

## Design decisions

The [UI standard](../standards/ui.md) allows OS-controlled material behind translucent islands. In dark and light mode respectively, Library and Details use 80% and 85% opacity, floating pills 88% and 92%, and dialogs and application popovers use 100% in both themes. These layers become opaque when material is unavailable. Legacy settings default to Mica and the 152 logical px cover preference. The slider also offers 112, 132, 180 and 216 logical px targets. Each row uses equal 2:3 tracks with a 12 px gap. The fixed Details panel and four-region F6 cycle are present at every supported width. Pending counts still represent additions and removals. Artwork refresh progress remains separate.

The shared scale uses 4 px small corners for badges and checkbox marks, 8 px icons, 10 px controls, 14 px islands and a 999 px pill radius clamped to the shape. Gap and inset are 12 px. An island has a 1 px edge and a black 17% shadow with a 3 px vertical offset and 12 px blur. The normal scrim is black at 45%. Contrast themes use the system background at 72% for the scrim, opaque content, system text and highlight colors and no island shadow. Island fill uses the theme surface, border uses the theme line, pills use the raised color, primary uses the adjusted accent and hover and selected states use the list palette. The ring combines two 2 px strokes, reversing black and white across themes and using system foreground and background for contrast themes.

## Reproduction

Run the isolated Windows fixture from this checkout with the pinned compiler and no live profile. Closing the window ends the ignored test.

```powershell
cargo test -p sync2steam-app --bin sync2steam --locked --offline desktop::tests::open_native_fixture -- --ignored --exact --nocapture
```

Select fixture materials with `SYNC2STEAM_FIXTURE_MATERIAL=alt` or `acrylic` (default Mica) and cover targets with `SYNC2STEAM_FIXTURE_SIZE=compact`, `small`, `large` or `xl` (default 152). The other test-only switches are `SYNC2STEAM_FIXTURE_COUNT=2000`, `SYNC2STEAM_FIXTURE_THEME=light` or `dark`, and `SYNC2STEAM_FIXTURE_SCROLL=1`. Set `SYNC2STEAM_FIXTURE_DPI` to 96, 120 or 192 for a simulated client DPI change. The title bar remains at monitor DPI. With the variable unset the app uses the native DPI. The debug test has no Workspace, live connector or Steam write authority. It shares a small set of generated images across the titles. Disk decoding, loading and eviction costs are outside this measurement.