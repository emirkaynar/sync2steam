# Sync2Steam releases

The [CI workflow](../../.github/workflows/ci.yml) checks pull requests, pushes to `master` and tags beginning with `v`. Windows x64 is the shipping platform. Ubuntu x64 exercises the headless workspace. The [Unix Steam adapter](../../crates/steam/src/files.rs) rejects managed writes outside tests and the [platform fallback](../../crates/app/src/platform/unsupported.rs) cannot hand off to Epic or use SteamGridDB.

## CI checks

The required `version` job always runs. It compares the PR merge commit with its first parent and reports the selected checks in the job summary. Renames count as both a deletion and an addition.

| Changes | Checks |
| --- | --- |
| Only the root README, contributing guide, changelog, agent instructions or Markdown under `docs/` and `.agents/` | Version and changelog validation. The required `linux` and `windows` jobs report skipped. |
| Rust source or tests under the crates, optionally with the documentation above | Linux formatting, headless Clippy and workspace tests. Windows dependency policy, desktop Clippy, full workspace tests on NTFS and [headless executable tests](../../crates/app/tests/entry_point.rs). |
| App entry point, CLI, or any other path, including build scripts, assets, manifests and CI files | All checks above, the full Windows headless suite, optimized builds, Linux CLI smoke checks and Windows package verification. |
| Push to `master` or a release tag | Full checks regardless of paths. Only tags proceed to publication. |

PRs and `master` can restore the Cargo registry index, crate archives and compiled debug dependencies. Only successful `master` builds populate a missing cache after cleaning workspace outputs. Keys separate operating systems, architectures, Rust toolchains and dependency inputs. Bump the `cargo-v1` prefix to invalidate caches after a build environment change. Tag builds bypass caches and rebuild from the locked inputs.

## Version policy

Use [Semantic Versioning](https://semver.org/). The first release starts at `0.0.1`. The earlier `0.1.0` development value had no GitHub tag or release. During initial development, use the next patch for compatible fixes and the next minor for feature milestones. Explain breaking changes and migrations in the release notes. Reserve `1.0.0` for a declared compatibility contract.

Change only the [workspace version](../../Cargo.toml). The four packages inherit it. Refresh the [lockfile](../../Cargo.lock) with `cargo tree --offline --target x86_64-pc-windows-msvc --depth 0` and review the diff. A version-only change should touch only the four local package entries. Keep dependency versions, the Rust pin, saved schemas, Steam collection counters and launcher version checks independent.

Put a single `## MAJOR.MINOR.PATCH` heading for the new version first in the [changelog](../../CHANGELOG.md). The [version check](../../scripts/release_version.py) compares all effective package versions against the manifest and extracts that section for GitHub. Each component must fit a Windows 16-bit field. [Windows resources](../../crates/app/build.rs) use the same text as the [CLI](../../crates/app/src/cli.rs) and append a zero to the numeric fields. Run the checks with Python 3.11 or newer.

```sh
python -B -m unittest discover -s scripts -p test_release_version.py
python scripts/release_version.py
```

## Local verification

Use the [Windows setup and commands](../../CONTRIBUTING.md#development-setup). The [packager](../../scripts/package-windows.ps1) includes the executable, project license and [third-party notices](../../scripts/write-third-party-notices.ps1). It [checks the extracted archive](../../scripts/test-windows-package.ps1) against the build, file and product versions, `--help` and `--version` before replacing the output. Keep the installed executable at its existing path so Steam shortcuts continue working.

For Ubuntu 24.04 x64, install rustup and a C toolchain for bundled SQLite. Run from the repository root with the [pinned toolchain](../../rust-toolchain.toml). Use separate disposable directories for fixtures and application state.

```sh
export SYNC2STEAM_TEST_ROOT="$(mktemp -d)"
export XDG_STATE_HOME="$(mktemp -d)"
cargo fetch --locked --target x86_64-unknown-linux-gnu
cargo clippy --workspace --all-targets --no-default-features --locked --offline -- -D warnings
cargo test --workspace --no-default-features --locked --offline
cargo build --release -p sync2steam-app --no-default-features --locked --offline
./target/release/sync2steam --help
./target/release/sync2steam --version
```

## Release checklist

- [ ] Refresh advisory, source and license checks for the Windows build. Review the [dependency inventory](../../.agents/architecture/decisions.md#direct-dependencies), including embedded assets and any changes in license texts. Record findings and exceptions in the [verification notes](../../.agents/testing/acceptance.md).
- [ ] Review the version, changelog, packaged executable and checksum. Include installation, upgrade, supported platform and live-client limitations.
- [ ] Require the `version`, `windows` and `linux` checks on `master`. Confirm they passed for the exact reviewed commit. Enable [immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases) before publishing.
- [ ] From that clean commit, create an annotated tag matching the manifest and push just that tag. For the initial release use `git tag -a v0.0.1 -m "Sync2Steam 0.0.1"` and `git push origin refs/tags/v0.0.1`. **This starts public release automation.**
- [ ] Confirm the tag run validates history, rebuilds and tests both platforms, and publishes the tested Windows ZIP and `SHA256SUMS`. The publish job alone has write access. It rechecks the remote tag and downloads the draft assets for verification before publication.
- [ ] Check the public download job and record the commit, run URL, digest and result. Only claim client compatibility after a separately authorized disposable-client test.

If upload or draft verification fails, inspect the existing draft, tag object and checksums before retrying. A duplicate release must fail. Never move a published tag or replace its binaries. Warn users in the release notes and issue a new patch if a published build is defective.
