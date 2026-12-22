# ADR 0004: Rune for the user interface

- Status: Accepted
- Date: 2026-12-22
- Supersedes: ADR 0001 for the UI toolkit. Rust stays.

## Context

EskaisRun exists because Raycast uses too much memory. With `gpui-kit` 0.6 the launcher used 25 MB of private memory, whether its window was visible or not, and it brought in seven advisories for unmaintained or vulnerable crates that had no compatible fix.

[Rune](https://github.com/anomalyco/rune) can draw a window entirely on the CPU, so the process never creates a GPU device.

## Decision

Draw the interface with Rune.

- **Git dependency.** Rune publishes no releases on crates.io, so the engineering baseline's exception applies: the workspace pins one exact commit. Changing it is a deliberate change with its own measurements.
- **CPU only.** The app uses `CpuFirst::Only`. That requires a window that is opaque and visible when it is created: transparent or hidden windows open on the GPU. A hidden start therefore creates no window at all.
- **Hiding closes the window.** The state stays, the window and its buffers go. The next activation creates the window again.
- **Few features.** Default features are off. Each one enabled is used by the launcher.
- **Look.** The interface follows the dark theme of `eskais-ui`: its tokens, the Geist typeface (SIL OFL 1.1) and Lucide icons (ISC). The files are bundled with their licences under `crates/eskaisrun-app/assets`.

## Measurements

One Windows 11 machine, private working set, same history and applications:

| | GPUI | Rune |
| --- | --- | --- |
| Started with Windows, not opened yet | – | 6 MB |
| Hidden after use | 25.1 MB | 11 MB |
| Visible, Root Search | 25.2 MB | 16.5 MB |
| Visible, Clipboard History | – | 19.3 MB |
| First frame after starting | 314 ms | 60 ms |

Showing a hidden launcher takes 14–21 ms to its first frame, or about 40 ms the first time after a hidden start.

## Consequences

- Rune is young and changes often. Upgrades can break the build, and there is no release channel to follow.
- Rune needs Rust 1.99, so `rust-toolchain.toml` pins that version.
- The executable is larger: 27 MB instead of 17 MB.
- The view and key handling run in ordinary unit tests, without a window.
- Only `eskaisrun-app` knows about Rune. The core, provider and platform crates do not depend on it, so replacing it again would touch that crate alone.
