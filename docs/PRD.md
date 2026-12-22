# EskaisRun — Product Requirements Document

**Status:** Draft v0.1  
**Platform:** Windows first; Linux later  
**Product type:** Native desktop launcher  

## 1. Problem

General-purpose launchers on Windows can be visually polished but consume more resources and expose much more functionality than is required for a fast daily workflow.

The target workflow is narrower:

- launch applications quickly;
- recall and paste recent clipboard items;
- retrieve project credentials quickly and safely;
- perform all common interactions without reaching for the mouse.

EskaisRun should optimize for this workflow instead of becoming a general extension platform.

## 2. Product vision

A native, visually polished, Raycast-like command launcher that appears instantly, is fully keyboard-driven, keeps a small memory footprint, and unifies applications, clipboard history and credentials behind one search box.

The user should usually complete an action with:

`global hotkey → short query → Enter`

or a secondary action with:

`global hotkey → short query → shortcut`

## 3. Product principles

1. **Keyboard first.** The input remains the conceptual focus. Arrow keys move selection; typing always edits the query.
2. **Latency is a feature.** Search, rendering and hotkey activation have explicit performance budgets.
3. **Memory is a feature.** Disabled capabilities must not initialize expensive subsystems.
4. **Security by separation.** EskaisRun is not a password manager and must not invent cryptography.
5. **Provider architecture, not plugin platform.** Internal providers are enough for v1.
6. **Windows quality first.** Linux support comes after the Windows workflow is excellent.

## 4. Scope

### P0 — MVP

- Global launcher hotkey (`Alt+Space` by default, changed in Settings).
- Application indexing and launching.
- Text clipboard history.
- Search across apps and clipboard with Nucleo.
- Frecency-based ranking.
- Keyboard-first navigation.
- Contextual action panel.
- Pin/unpin clipboard entries.
- Applications left out of the clipboard history, chosen from something copied from them.
- Screen capture: choose an area or a window, which goes to the clipboard and its history, and draw on it first when needed.
- Web: a query can be searched, or opened when it is an address, in the default browser.
- Snippets: named texts kept until they are deleted, written by hand or saved from the clipboard.
- Notice of new versions: one request a day to the releases page on GitHub, which sends nothing about the user and can be turned off. It never downloads or installs anything by itself.
- Local SQLite persistence.
- Settings for hotkey, history limit and retention.
- Performance metrics / benchmark harness.

### P1 — Secrets

- `SecretProvider` abstraction.
- KeePass/KDBX integration as the first provider.
- Search title, username, URL, folder/project and tags.
- Copy username.
- Copy password.
- Copy TOTP when available.
- Open associated URL.
- Open/edit entry in KeePass/KeePassXC when possible.
- Password/TOTP copies must be excluded from EskaisRun clipboard history.
- Sensitive clipboard content auto-clears after a configurable timeout.

### P2 — File search

- Windows: the index Windows Search already keeps ([ADR 0005](adr/0005-windows-search-index.md)). Everything can come later as an option.
- Linux: FFF provider.
- File search should not require EskaisRun to maintain a complete filesystem index on Windows.

### Explicit non-goals for v1

- AI/chat features.
- General extension marketplace.
- Calendar/email integrations.
- Window management.
- Browser replacement features.
- Cloud sync owned by EskaisRun.
- Building a custom password vault or custom cryptography.

## 5. Core UX

### 5.1 Opening

Default global shortcut: `Alt+Space`.

Opening the launcher should:

- show the window near the upper-center of the active monitor;
- focus the search field immediately;
- keep the previous query only when explicitly configured;
- preselect the highest-ranked result.

### 5.2 Keyboard map

| Shortcut | Behaviour |
|---|---|
| `Alt+Space` | Show/hide launcher |
| `↑` / `↓` | Previous/next result |
| `Enter` | Execute primary action |
| `Tab` | Open actions for selected result |
| `Esc` | Close actions / clear query / close launcher |
| `Ctrl+C` | Contextual copy action |
| `Ctrl+Shift+C` | Copy secret password where applicable |
| `Ctrl+T` | Copy TOTP where applicable |
| `Ctrl+P` | Pin/unpin where applicable |
| `Ctrl+,` | Settings |
| `Ctrl+S` | Save the clipboard entry as a snippet |
| `Ctrl+N` / `Ctrl+E` | New / edit snippet |

The implementation should model these as commands, not scattered key-condition logic.

### 5.3 Action panel

Each search result exposes:

- one primary action;
- zero or more secondary actions;
- optional keyboard shortcuts.

`Tab` opens a filtered action list for the selected result. `↑/↓` navigates it, `Enter` executes, and `Esc` or `Tab` returns to results.

### 5.4 Search

Normal search is universal. Optional prefixes may narrow providers:

- `a:` apps
- `c:` clipboard
- `s:` secrets
- `f:` files

Prefixes are accelerators, never required.

### 5.5 Ranking

Initial ranking combines:

- fuzzy-match score;
- exact/prefix match bonus;
- provider weight;
- recency;
- frequency;
- pinned status.

Repeated choices should materially reduce the number of characters needed for common actions.

## 6. Visual design

Direction: Raycast × Linear × Zed × shadcn.

Characteristics:

- compact dark neutral surfaces;
- subtle 1 px borders;
- restrained radius;
- high-quality typography;
- strong selected-row state without visual noise;
- consistent icon sizing;
- visible keyboard hints;
- short opacity/translation transitions only;
- no decorative animation that adds input latency;
- blur/acrylic only if measurements show negligible cost.

The application should feel native and premium, not like a web page in a desktop shell.

## 7. Technical architecture

```text
Global Hotkey
     │
     ▼
Launcher State / Command Dispatcher
     │
     ├── Query + selection + mode
     ├── Keymap → Command
     └── Action execution
     │
     ▼
Search Aggregator
     │
     ├── AppProvider
     ├── ClipboardProvider
     ├── SecretProvider       [P1]
     └── FileSearchProvider   [P2]
     │
     ▼
Nucleo + EskaisRun ranking/frecency
     │
     ▼
Rune render
```

### Proposed crates/modules

```text
crates/
├── app                 desktop entry point
├── core                commands, state, ranking, provider interfaces
├── search              Nucleo adapter and aggregation
├── storage             SQLite / migrations
├── platform-windows    hotkeys, clipboard, app discovery
├── platform-linux      later
├── provider-apps
├── provider-clipboard
├── provider-keepass    P1
├── provider-files      P2
└── ui                  Rune view + theme
```

## 8. Data model

### Clipboard entry

- id
- text
- normalized_text/hash
- created_at
- last_used_at
- use_count
- pinned
- source_app when available

Secrets must never be persisted into this table.

### Usage/frecency

Store stable result identity separately from display text so renamed applications or provider metadata changes do not destroy learned ranking where avoidable.

## 9. Security requirements

1. Never store KeePass passwords or TOTPs in EskaisRun SQLite.
2. Do not log secret values.
3. Secret values should exist in memory for the shortest practical duration.
4. Sensitive clipboard writes must not be ingested into EskaisRun history.
5. Mark Windows clipboard content to avoid history/cloud processing where supported.
6. Auto-clear sensitive clipboard values after a configurable timeout (default proposal: 20 seconds).
7. Lock/re-auth semantics are owned by the secret provider.
8. Do not implement custom cryptography unless the product scope explicitly changes and receives a separate security design.

## 10. Performance budgets

These are product targets to validate with benchmarks, not assumptions.

| Metric | Target |
|---|---:|
| Warm hotkey → first visible frame | `< 30 ms` |
| Query → ranked results (apps/clipboard) | `< 5 ms` typical |
| Idle CPU | effectively `0%` |
| Idle working set | `< 40 MB` target |
| Stretch idle working set | `< 25 MB` |
| Cold startup | `< 150 ms` target |

The project must establish a baseline before turning any target into a CI failure threshold.

## 11. Benchmarking

Maintain repeatable benchmarks for:

- cold startup;
- warm launcher activation;
- idle working set;
- app query latency;
- clipboard query latency at 100 / 1k / 10k rows;
- mixed-provider ranking;
- UI frame time during rapid typing;
- clipboard ingestion overhead.

Every architectural dependency that materially increases idle memory or startup time should be justified with measured value.

## 12. Milestones

### M0 — HTML interaction prototype

Validate visual hierarchy and keyboard model before native implementation.

### M1 — Native launcher shell

- window and theme
- global hotkey
- command dispatcher
- keyboard navigation
- fake/static result provider

### M2 — Apps + clipboard

- Windows app provider
- clipboard listener
- SQLite
- Nucleo
- ranking/frecency
- pins

At this point EskaisRun should already be useful daily.

### M2c — Windows application lifecycle

- release builds are GUI applications without a console window
- resident process with explicit launcher hide/show semantics
- system tray (Open, Start with Windows, Quit)
- single instance with a native activation signal
- per-user Start with Windows registration (no service, no elevation)
- per-user installer that preserves user state across upgrades

### M3 — KeePass

- secret provider spike
- search metadata
- secure copy actions
- clipboard exclusion/auto-clear

### M4 — Files

- Search Files command over the Windows Search index
- FFF on Linux / portable fallback

### M5 — Linux

Only after the Windows product and performance budgets are stable.

## 13. MVP acceptance criteria

The MVP is complete when:

- `Alt+Space` reliably opens EskaisRun from another application;
- the mouse is unnecessary to launch an application or paste a clipboard item;
- continuous typing remains responsive while results update;
- apps and clipboard results are ranked together;
- `Tab` exposes contextual actions;
- pinned clipboard items survive restart;
- no clipboard content leaves the local machine through EskaisRun;
- benchmark results are documented for a known machine/build;
- the product is pleasant enough to use instead of Flow/Raycast for the defined scope.
