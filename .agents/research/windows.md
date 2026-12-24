# Windows bindings

## Task Scheduler ownership, 2026-12-17

The [release 101 notes](https://github.com/microsoft/windows-rs/releases/tag/101) say that `VARIANT` no longer clears itself on drop. An isolated Rust 1.100.0 MSVC probe with the app's features found drop cleanup in the published `windows` 0.101.0 crate. [Upstream issue 5572](https://github.com/microsoft/windows-rs/issues/5572) reports the same discrepancy for a different caller.

Keep [task registration](../../crates/app/src/background_updates/policy/task_scheduler.rs) on 0.62.2. Before migrating, run a disposable program with a fabricated owned BSTR in a local variant and count clear calls in the debugger on success and early return. Expect one cleanup per owned value. No scheduler registration or live account is needed.
