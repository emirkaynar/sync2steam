# Finding code in Sync2Steam

Start with the action the user takes. In the application crate, each feature owns its headless operations and its GPUI views. The desktop shell supplies navigation, focus, jobs and feedback shared between features.

| Change | Start here |
| --- | --- |
| Read store inventory, refresh the library or switch profiles | [Store scan](../../crates/app/src/library/scan.rs) and [library session](../../crates/app/src/library/session.rs) |
| Match game copies and save per-profile links | [Title matching](../../crates/app/src/library/copies/matching.rs) and [copy preferences](../../crates/app/src/library/copies.rs) |
| Change a selection, filter, card or row | [Library model](../../crates/app/src/library/model.rs), [grid](../../crates/app/src/library/grid.rs) and [list](../../crates/app/src/library/list.rs) |
| Find missing covers or incorrect matches | [Provider lookups](../../crates/app/src/artwork/library_lookups.rs), [title matching](../../crates/app/src/artwork/matching.rs) and [SteamGridDB requests](../../crates/app/src/artwork/provider.rs) |
| Change a saved image, its preview or cache cleanup | [Selection](../../crates/app/src/artwork/selection.rs), [storage](../../crates/app/src/artwork/storage.rs) and [cache maintenance](../../crates/app/src/artwork/cache.rs) |
| Change the artwork sheet, picker or lazy loading | [Details](../../crates/app/src/artwork/ui/details.rs), [gallery](../../crates/app/src/artwork/ui/details/gallery.rs) and [viewport loader](../../crates/app/src/artwork/ui/viewport.rs) |
| Publish artwork to Steam | [Artwork publication](../../crates/app/src/artwork/publish_to_steam.rs) delegates writes to the [Steam adapter](../../crates/steam/src/managed.rs) |
| Change Steam visual cues | [Settings preview](../../crates/app/src/settings/artwork_panel/cues.rs), [cue selection](../../crates/app/src/artwork/cues.rs), [slot refresh](../../crates/app/src/artwork/cues/refresh.rs), [rendering](../../crates/steam/src/cues.rs) and [mask export](../../crates/steam/src/cues/assets/README.md) |
| Apply selected shortcuts or change the restart prompt | [Desktop Apply](../../crates/app/src/steam_sync/shortcut_restart.rs) and [selection planner](../../crates/app/src/steam_sync/apply_selection.rs). Persisted CLI drafts use the [draft planner](../../crates/app/src/steam_sync/cli_drafts.rs) |
| Browse backups, restore or recover | [History view](../../crates/app/src/backups/view.rs), [restore operations](../../crates/app/src/backups/restore.rs) and [Steam transactions](../../crates/steam/src/transaction.rs) |
| Change scheduled checks or shortcut launch | [Installation check](../../crates/app/src/background_updates/policy/installation_check.rs), [scheduler](../../crates/app/src/background_updates/policy/task_scheduler.rs) and [dispatcher](../../crates/app/src/launch/mod.rs) |
| Change settings, window chrome, notices or footer | [Preferences](../../crates/app/src/settings/mod.rs), [settings dialog](../../crates/app/src/settings/dialog.rs), [shell](../../crates/app/src/desktop/shell.rs), [notices](../../crates/app/src/desktop/notices.rs) and [footer](../../crates/app/src/desktop/footer_status.rs) |
| Integrate with Windows | [Platform bindings](../../crates/app/src/platform/windows) own HTTP, credentials, Steam registry reads and URI activation. The launch and scheduling features own their respective process and task lifecycles. |
| Add a store or change product identity | [Connector guide](adding-a-store.md), [store adapters](../../crates/stores/src) and [pure domain types](../../crates/core/src/lib.rs) |

## Placing new code

For example, if the Library shows a cover but Steam receives an empty portrait on Apply, trace the saved choice, its inclusion in the shortcut request, and the reviewed write in that order. The grid can display a cached thumbnail before an original is ready for publication. [Saved originals](../../crates/app/src/artwork/storage.rs) · [Shortcut artwork inputs](../../crates/app/src/steam_sync/artwork_inputs.rs) · [Steam Apply](../../crates/steam/src/managed/shortcut_apply.rs)

Keep a feature's state, operations, views and tests together. Name a new module for the task it owns. Extract a shared module when multiple features actually depend on that behavior. The [workspace handle](../../crates/app/src/workspace.rs) locates application state. Feature modules implement its operations. The [native entry point](../../crates/app/src/main.rs) routes the CLI and desktop. The [WASM entry point](../../crates/app/src/web_preview.rs) renders the same views with fixture data.

GPUI types belong in presentation modules. Store adapters supply evidence and handoffs. Only the Steam crate may mutate Steam files. A user action that crosses these boundaries should have an explicit call path from the view or CLI, through the feature operation, to the adapter.
