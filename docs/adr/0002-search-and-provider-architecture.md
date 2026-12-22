# ADR 0002: Unified search with provider boundaries

- Status: Accepted
- Date: 2026-09-14

## Context

Applications, clipboard entries, secrets and files have different lifecycles and storage mechanisms. Treating one filesystem index as the universal launcher index would couple resource usage and platform behavior to a single backend.

## Decision

Use a small provider model feeding a unified ranking layer.

- Apps, clipboard and secret metadata become in-memory search candidates.
- Nucleo is the planned fuzzy matcher for unified candidates.
- Frecency is owned by EskaisRun and combined with fuzzy score/provider weighting.
- Windows file search delegates to an existing index rather than keeping its own. [ADR 0005](0005-windows-search-index.md) chooses Windows Search; this ADR first named Everything.
- Linux/file fallback can evaluate FFF later behind the same file-provider boundary.

Provider implementations must not leak into UI state.

## Consequences

The launcher can remain light while still presenting one search surface, and platform/file-search substitutions do not require rewriting the UI or core interaction model.
