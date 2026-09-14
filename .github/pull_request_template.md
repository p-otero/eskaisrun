## Summary

<!-- What changed and why? -->

## Validation

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- [ ] `cargo nextest run --workspace --all-features`
- [ ] `cargo deny check`
- [ ] `pwsh ./scripts/check-architecture.ps1`
- [ ] `cargo build --workspace --release`

## Keyboard-first UX

- Keyboard-only path tested: <!-- describe it, or N/A -->
- Screenshot/video evidence for UI changes: <!-- link/attach, or N/A -->

## Performance

- Expected impact on startup / activation / idle RAM / search latency: <!-- describe or N/A -->
- Measurements added or updated: <!-- describe or N/A -->

## Security

- Clipboard/secrets behavior changed: <!-- yes/no -->
- If yes, explain how secret persistence, logging and clipboard-history exclusion are covered by tests.

## Dependencies

- New dependencies: <!-- list and justify, or N/A -->
- Git dependencies: <!-- must be N/A unless backed by an ADR and exact SHA -->
