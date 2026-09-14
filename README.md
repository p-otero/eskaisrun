# EskaisRun

A tiny, keyboard-first launcher for Windows, inspired by Raycast but deliberately focused on speed, low memory usage, clipboard history, and secure access to project credentials.

## Product principles

- **Keyboard first** — mouse optional for the core workflow.
- **Instant** — the launcher should feel immediate when summoned and while typing.
- **Small** — no Electron, no WebView, no Node runtime.
- **Focused** — apps, clipboard, secrets first; everything else must justify its cost.
- **Local-first** — clipboard and usage data stay local.
- **Do not reinvent cryptography** — secrets come from a dedicated provider such as KeePass/KDBX.

## Proposed stack

- Rust
- GPUI + `gpui-component`
- Nucleo for fuzzy matching
- SQLite for clipboard history, frecency and settings
- Windows APIs via `windows-rs`
- KeePass/KDBX behind a `SecretProvider`
- Everything IPC for Windows file search later
- FFF as a Linux / portable file-search provider later

## First milestone

1. Global `Alt+Space` hotkey.
2. Search installed applications.
3. Clipboard text history.
4. Full keyboard navigation.
5. Action panel.
6. Performance instrumentation from day one.

Then add KeePass/KDBX secrets.

## Docs

- [PRD](docs/PRD.md)
- [Interactive HTML mockup](mockup/index.html)
