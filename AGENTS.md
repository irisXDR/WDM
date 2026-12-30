# Agent notes

## Architecture (read first)

WDM uses the same application logic and UI on every supported OS.

- `src/appcore/` - `AppCore`: all application logic (queues, schedules, add/duplicate/category policy, engine events, auth flow, the browser/MCP command surface `handle_command`, list/sort/find view model). UI-agnostic: it talks to the UI through an `Effect` stream and to the OS through the `Platform`/`Persist` traits. Every behaviour fix goes HERE, once, with a test.
- `src/platform/` - per-OS services behind one API: IPC (named pipe / Unix socket), native-messaging manifests, autostart, system proxy, disk space, quarantine flag, open/reveal/sound/shutdown, `SystemPlatform`.
- `src/engine.rs`, `model.rs`, `store.rs`, `net.rs`, `mkv.rs`, `isom.rs`, ... - the portable download engine and data model.
- `crates/wdm-ui/` - the shared egui application. `dlgrt` renders the dialog templates in `src/layouts.rs`; dialog logic lives in `crates/wdm-ui/src/dialogs/`.
- Legacy Win32 integrations that the shared app still uses live in `src/platform/win32.rs`.
- `crates/wdm-mcp` - MCP server over the IPC endpoint.

## Rules

- Work directly on `master` and push completed changes to `origin/master`.
- Logic changes go in appcore (with a test), OS differences in platform, UI crates contain rendering only.
- Tests must never touch the real data dir, the default IPC endpoint, the user's home, browser dirs, LaunchAgents or the registry: use temp dirs, `Endpoint::named(..)`, injected roots. Only ONE test may mutate `WDM_DATA_DIR`.
- Dev runs of a GUI/IPC build: set `WDM_DATA_DIR=<temp dir>` and `WDM_IPC_SUFFIX=dev<n>` so you cannot collide with a running real WDM.
- Do NOT run blanket `cargo fmt`/`cargo fmt -p …`. Many sources are intentionally compact and not rustfmt-clean, including `src/layouts.rs`, `crates/wdm-ui/src/cmd.rs` and `crates/wdm-ui/src/dialogs/grab_list.rs`; one rustfmt pass rewrites thousands of unrelated lines. Match the surrounding style instead, and check `git diff --stat` before committing: if a file you did not mean to rewrite shows more than a few lines of diff, restore it.
- Tests: `cargo test --workspace`. CI (GitHub Actions) builds and tests on Windows and Linux; the macOS job only exists once the repo is public. Verify macOS-only code on a Mac: `cargo build --workspace && cargo test --workspace`.
- `cfg(target_os = "macos")` code is compiled by nothing on the Windows dev box or in private CI: keep it tiny and isolated, and list every such line when you touch it.

## Releasing

Manual, version-file driven: bump `version.md` (root, exactly `x.y.z`) AND the `version` field in all three Cargo.tomls together, push, then dispatch the `Release` workflow. The validate job refuses mismatches and duplicate tags. The workflow builds the Windows MSI + portable zip + signed extension, Linux deb/rpm/AppImage/tarball (x86_64 + aarch64), macOS dmg (arm64 + x86_64), the FreeBSD tarball, signs the update manifest, and publishes everything with SHA256SUMS to a GitHub release tagged `v<x.y.z>`. wdm.exe carries its icon/version/manifest resources via `crates/wdm-ui/build.rs` — never bypass that with a manual rc edit; the crate version is the single source.

The release job requires the unencrypted OpenSSH Ed25519 signing key in the GitHub Actions secret `WDM_RELEASE_SIGNING_KEY`. Keep it outside the repository and back it up securely. Its public key must match `RELEASE_SIGNER` in `install.sh`. The job signs `SHA256SUMS.txt` and verifies its signature before publication. To rotate the release key, update that pin and the GitHub secret together; existing copies of the shell installer keep the old pin. This key is distinct from the Windows update and browser extension signing keys.

## Download speed checks

- `WDM_NET_TRACE=<file>` makes the engine append one line per connection event (probe answer, range requests and answers, first data, refusals, splits, takeovers, the learned server connection limit). Use it before guessing why a download is slow.
- Public routes are noisy (one file took 40 s, then 76 s a few minutes later): compare apps back to back, several rounds, never single runs.

## Linux checks

Verify Unix-only changes on real Linux (a native system, CI, or WSL).
In WSL, build from its own filesystem (not under `/mnt/c` or `/mnt/d`).
Run `cargo test -p wdm --lib` and `cargo check --workspace`. If a platform
was not exercised, state that in the verification report.
