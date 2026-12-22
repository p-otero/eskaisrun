# Engineering Baseline

EskaisRun is deliberately small, native, keyboard-first, and performance-sensitive. This baseline exists so fast AI-assisted implementation does not trade away architectural clarity, security, or resource discipline.

## Technology baseline

- Rust stable, edition 2024.
- Windows 11 x64 first. Linux is a later platform target behind platform boundaries.
- Rune for the desktop UI, drawn on the CPU and pinned to an exact commit (see [ADR 0004](adr/0004-rune-ui.md)).
- `Nucleo` for unified fuzzy matching/ranking when search is introduced.
- SQLite for durable clipboard history, frecency and settings when persistence is introduced.
- `windows-rs` for Windows APIs.
- KeePass/KDBX through a provider boundary; EskaisRun does not implement its own password-vault cryptography.
- Everything IPC for Windows file search after the core launcher is stable. FFF remains a later Linux/fallback option.
- `tracing` for structured diagnostics when diagnostics are introduced.
- Prefer synchronous/simple code. Do not add a global async runtime without a concrete need.

## Workspace boundaries

- `eskaisrun-core`: pure domain state, commands, ranking primitives and interaction state. No Rune, Win32, SQLite or provider-specific dependencies.
- `eskaisrun-platform`: OS integration such as global hotkeys, clipboard primitives, foreground-window behavior and later platform adapters.
- `eskaisrun-providers`: applications, clipboard, secrets and file providers. May depend on core; must not depend on the app crate.
- `eskaisrun-app`: composition root and UI shell. It may depend on the other crates.

The UI must not query SQLite, Win32 or KeePass directly. Provider/platform details stay behind explicit interfaces.

## Enforced code rules

CI fails on any of these. The configuration holds the full list; this is why it exists.

| Rule | Where | Reason |
|---|---|---|
| No `unwrap`, `expect`, `panic!`, `[index]` or string slicing outside tests | `Cargo.toml` | The release profile aborts on panic, so one of these closes the launcher. |
| Every `unsafe` block says why it is sound; `unsafe` only in `eskaisrun-platform` | `Cargo.toml` | Win32 calls are the only code the compiler cannot check. |
| No `as` conversions | `Cargo.toml` | They truncate and change sign silently. |
| Exceptions use `#[expect(..., reason = "...")]`, never `#[allow]` | `Cargo.toml` | An exception explains itself and disappears when it is no longer needed. |
| Functions up to 80 lines, 6 arguments, 2 `bool` arguments, 5 levels of nesting | `clippy.toml` | Larger ones do more than one thing. |
| Files up to 800 lines before their tests | `check-architecture.ps1` | Same, for modules. |
| Each crate has a closed list of direct dependencies | `check-architecture.ps1` | A new dependency becomes a visible decision. |
| `rusqlite`, `global-hotkey` and `rune` stay behind the crate that owns them | `deny.toml` | Covers indirect dependencies too. |
| `view.rs` does not reach Windows, the workers or launching | `check-architecture.ps1` | Drawing reads state and never changes it. |

Left out on purpose: `option_if_let_else` asks for closures where `if let` reads better, and `redundant_pub_crate` contradicts rustc's `unreachable_pub`. Enabling Clippy's whole `restriction` group is not a goal: its lints contradict each other.

## Dependency policy

- Prefer the standard library and existing dependencies over adding another crate.
- `Cargo.lock` is committed.
- Wildcard dependency versions are forbidden.
- Git dependencies are forbidden by default. Any exception needs an ADR, an exact commit SHA, and a reason that crates.io cannot satisfy the requirement.
- Avoid overlapping crates that solve the same problem.
- New dependencies should be justified in the PR description, including resource or binary-size impact when relevant.

## Required local gates

Before a PR is considered ready:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace --all-features
cargo deny check
pwsh ./scripts/check-architecture.ps1
cargo build --workspace --release
```

CI mirrors these checks. Plain `cargo test --workspace` remains a valid fallback when nextest is not installed locally.

## Testing strategy

### Unit

Core state and command behavior should be testable without opening a window. Keyboard navigation is modeled as commands/state transitions rather than scattered key-conditionals.

### Integration

Providers should be testable with fakes. Security-sensitive clipboard behavior requires regression tests: secrets copied by EskaisRun must never be re-ingested into EskaisRun clipboard history.

### E2E

M1 starts with a Windows smoke path and headless/state-level interaction tests. Native UI automation is added only when the accessibility tree and Rune integration are stable enough to avoid flaky CI.

Any user-facing interaction must have a keyboard-only acceptance path.

## Performance budgets

Initial targets are hypotheses until measured on a real build:

- cold startup: < 150 ms target;
- warm global-hotkey activation to first visible frame: < 30 ms target;
- idle private memory: < 15 MB hidden, < 25 MB visible;
- idle CPU: effectively 0%;
- unified search over 10k in-memory candidates: < 5 ms target.

Algorithmic benchmarks may become PR gates once baselines are stable. Startup, hotkey latency and RAM should initially run as manual/nightly measurements because hosted-runner noise makes hard PR thresholds unreliable.

A significant regression should be called out in the PR even when it is not yet an automated failure.

## Security rules

- Never persist a secret in clipboard history.
- Secret clipboard writes must request OS-level exclusion from clipboard history/cloud processing where supported and must be cleared after a configurable timeout.
- Never log secret values, KDBX master credentials, TOTP seeds or clipboard contents classified as secret.
- KDBX remains the source of truth; EskaisRun is an access surface, not a new vault implementation.
- Avoid personal cloud synchronization assumptions for corporate credentials.

## CI/CD

Required CI runs on GitHub-hosted runners. Everything that builds runs on `windows-latest`, because Windows is the supported product platform; formatting, architecture and dependency checks run on Linux, where minutes cost less. Performance validation is started by hand and compares two builds on the same machine.

Windows minutes are the scarce resource, so CI spends them on compiling as little as possible:

- `main` saves the dependency cache and pull requests only read it;
- test builds carry no debug symbols, and the release build of CI skips LTO. The Release workflow builds with the full profile and checks the result before publishing it;
- the Release workflow finds out on Linux whether there is anything to publish;
- Dependabot opens one pull request with every update.

### No timing in tests

A test result never depends on how fast the machine is:

- wait for the condition itself (`settle`, a channel, `Wait-EskaisRunRedraw`), not for an amount of time. A time limit only reports a failure; it never decides the result;
- stop the clock: `LauncherStartup::clock` gives tests a fixed date.

Tags matching `v*` build a release binary, generate SHA-256 checksums and create a GitHub Release with a per-user Inno Setup installer (`EskaisRun-<version>-setup.exe`). Release builds are GUI-subsystem executables verified by `scripts/verify-gui-subsystem.ps1`. Code signing, WinGet and auto-update remain explicitly deferred.

## Definition of Done

A change is done only when applicable checks are true:

- formatting and clippy are clean;
- unit/integration tests pass;
- architecture and dependency gates pass;
- release build succeeds;
- the keyboard-only path is verified;
- UI changes include screenshot/video evidence in the PR;
- performance impact is considered;
- clipboard/secrets changes include security regression coverage.

Passing compilation alone is not completion.
