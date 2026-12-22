# EskaisRun

A tiny, keyboard-first launcher for Windows, focused on speed, low memory usage, clipboard history, screenshots, and secure access to project credentials.

## Install

Download `EskaisRun-<version>-setup.exe` from the [latest release](https://github.com/p-otero/eskaisrun/releases/latest). It needs 64-bit Windows 10 (1809) or later and no administrator rights. The installer is not signed yet, so Windows may ask before running it.

Open it with `Alt+Space`. `Ctrl+K` shows what can be done with the selected item and `Ctrl+,` opens Settings.

Screenshot Area, Screenshot and Annotate and Copy Text from Screen have no shortcut at first: select them, press `Ctrl+K` and choose Set Hotkey. Drag to select an area or click a window.

## Product principles

- **Keyboard first** — mouse optional for the core workflow.
- **Instant** — the launcher should feel immediate when summoned and while typing.
- **Small** — no Electron, no WebView, no Node runtime.
- **Focused** — apps, clipboard, secrets first; everything else must justify its cost.
- **Local-first** — clipboard and usage data stay local. Its only request to the internet asks GitHub once a day for the latest version, and can be turned off.
- **Do not reinvent cryptography** — secrets come from a dedicated provider such as KeePass/KDBX.

## Stack

- Rust stable, edition 2024
- [Rune](https://github.com/anomalyco/rune) for the interface, drawn on the CPU ([why](docs/adr/0004-rune-ui.md))
- The dark theme of `eskais-ui`, with Geist and Lucide icons
- Nucleo for fuzzy matching
- SQLite for clipboard history, frecency and settings
- Windows APIs via `windows-rs`
- KeePass/KDBX behind a `SecretProvider`
- The Windows Search index for file search ([why](docs/adr/0005-windows-search-index.md))
- FFF as a Linux / portable file-search provider later

## First milestone

1. Global `Alt+Space` hotkey.
2. Search installed applications.
3. Clipboard history for text and images, with previews, pins, labels and type filters.
4. Full keyboard navigation.
5. Action panel.
6. Performance instrumentation from day one.
7. File search by name.
8. Snippets, and Settings for the global shortcut, new versions and ignored applications.
9. Screen capture of an area or a window, with arrows, boxes, text, hidden parts and a note for whoever receives it ([why it is our own](docs/adr/0006-screen-capture.md)).
10. Web searches and addresses in the default browser.
11. Text in images: images in the clipboard history are found by what they say, and their text can be copied ([how](docs/adr/0007-text-in-images.md)).

Then add KeePass/KDBX secrets.

## Engineering

Every change is expected to pass formatting, clippy, tests, dependency policy, architecture checks and a release build. Performance and security regressions are first-class review concerns, not cleanup work.

See [Engineering Baseline](docs/ENGINEERING.md) and the [ADRs](docs/adr/).

## Docs

- [PRD](docs/PRD.md)
- [Engineering Baseline](docs/ENGINEERING.md)
- [Interactive HTML mockup](mockup/index.html)

## License

[MIT](LICENSE). Geist is under the [SIL Open Font License](crates/eskaisrun-app/assets/fonts/OFL.txt) and the Lucide icons under [their own license](crates/eskaisrun-app/assets/icons/LUCIDE-LICENSE.txt).
