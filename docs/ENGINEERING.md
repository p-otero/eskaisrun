# Engineering Baseline

EskaisRun is deliberately small, native, keyboard-first, and performance-sensitive. This baseline exists so fast AI-assisted implementation does not trade away architectural clarity, security, or resource discipline.

## Technology baseline

- Rust stable, edition 2024.
- Windows 11 x64 first. Linux is a later platform target behind platform boundaries.
- GPUI family for the desktop UI. M1 should prefer `gpui-kit` 0.6.x as the integration facade because it keeps GPUI/base/component versions aligned; the exact version is pinned when M1 lands.
- `Nucleo` for unified fuzzy matching/ranking when search is introduced.
- SQLite for durable clipboard history, frecency and settings when persistence is introduced.
- `windows-rs` for Windows APIs.
- KeePass/KDBX through a provider boundary; EskaisRun does not implement its own password-vault cryptography.
- Everything IPC for Windows file search after the core launcher is stable. FFF remains a later Linux/fallback option.
- `tracing` for structured diagnostics when diagnostics are introduced.
- Prefer synchronous/simple code. Do not add a global async runtime without a concrete need.

## Workspace boundaries

- `eskaisrun-core`: pure domain state, commands, ranking primitives and interaction state. No GPUI, Win32, SQLite or provider-specific dependencies.
- `eskaisrun-platform`: OS integration such as global hotkeys, clipboard primitives, foreground-window behavior and later platform adapters.
- `eskaisrun-providers`: applications, clipboard, secrets and file providers. May depend on core; must not depend on the app crate.
- `eskaisrun-app`: composition root and UI shell. It may depend on the other crates.

The UI must not query SQLite, Win32 or KeePass directly. Provider/platform details stay behind explicit interfaces.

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

Core state and command behavior should be testable without opening a GPUI window. Keyboard navigation is modeled as commands/state transitions rather than scattered key-conditionals.

### Integration

Providers should be testable with fakes. Security-sensitive clipboard behavior requires regression tests: secrets copied by EskaisRun must never be re-ingested into EskaisRun clipboard history.

### E2E

M1 starts with a Windows smoke path and headless/state-level interaction tests. Native UI automation is added only when the accessibility tree and GPUI integration are stable enough to avoid flaky CI.

Any user-facing interaction must have a keyboard-only acceptance path.

## Performance budgets

Initial targets are hypotheses until measured on a real build:

- cold startup: < 150 ms target;
- warm global-hotkey activation to first visible frame: < 30 ms target;
- idle working set: < 40 MB target;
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

Required CI runs on `windows-latest` because Windows is the supported product platform. Linux checks are added only once Linux code exists.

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
