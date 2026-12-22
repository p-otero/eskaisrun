# ADR 0001: Rust and the GPUI family for the native shell

- Status: Superseded by [ADR 0004](0004-rune-ui.md) for the UI toolkit
- Date: 2026-09-14

## Context

EskaisRun targets an extremely small, responsive Windows launcher with a polished Raycast/Linear/Zed-like UI. Electron/WebView runtimes conflict with the product's resource goals. The UI must also be keyboard-first and support custom rendering rather than inheriting traditional desktop-widget aesthetics.

## Decision

Use Rust stable (edition 2024) for the application and the GPUI family for the native shell.

For M1, prefer the `gpui-kit` 0.6 series facade instead of independently selecting GPUI and component crate versions. It packages compatible GPUI, base and modern component layers together and avoids duplicate/incompatible GPUI types.

The dependency is not added in this baseline PR; M1 pins and validates the exact version against Windows startup, memory and rendering behavior.

## Consequences

- Native Rust executable with no Node/WebView runtime.
- Modern themed components are available without building a complete design system from zero.
- GPUI remains pre-1.0 and may introduce breaking changes; upgrades must therefore be deliberate.
- If M1 cannot meet Windows reliability or resource budgets, Slint remains the fallback to evaluate before rewriting application/domain layers.
