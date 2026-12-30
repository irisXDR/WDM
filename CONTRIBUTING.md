# Contributing to WDM

Thanks for helping. Bug reports, fixes and new protocol support are welcome.

## Before you start

- Read [AGENTS.md](AGENTS.md) - it describes the current architecture (AppCore, the
  platform layer, the egui UI) and the project rules. It is the source of
  truth for where code belongs.
- Search existing issues before opening a new one.

## Building

```sh
cargo build --workspace --locked  # library, wdm (egui app) and wdm-mcp
cargo test --workspace --locked   # full suite
```

Linux needs the egui/X11/Wayland development packages listed in the README.

## Where changes go

- Behaviour and policy -> `src/appcore/` (with a test).
- OS differences -> `src/platform/`.
- Rendering and dialog wiring -> `crates/wdm-ui/`.
- Engine, model, storage, networking -> the module that owns them.

Do not run a blanket `cargo fmt`: several files are intentionally compact.
Match the surrounding style instead.

## Tests

Every behaviour change needs a test. Tests must never touch the real data
directory, the default IPC endpoint, the user's home, browser directories or
the registry - use temp directories and injected roots.

## Pull requests

- One logical change per pull request.
- Describe what changed and why, and how you tested it.
- Keep existing behaviour unless the change is the point of the PR.
