# ADR 0003: KeePass/KDBX is the secrets source of truth

- Status: Accepted
- Date: 2026-09-14

## Context

EskaisRun should make work credentials fast to retrieve without becoming a new password manager or inventing cryptography.

## Decision

Treat KeePass/KDBX as an external secrets provider and source of truth.

EskaisRun may search non-secret metadata and request username/password/TOTP actions, but must not persist secret values in its own SQLite database or clipboard history. Secret clipboard writes must use platform exclusion flags where available and clear after a configurable timeout.

Browser autofill remains the responsibility of KeePassXC-Browser or equivalent browser integration.

## Consequences

The security-critical scope is reduced substantially. Secret-provider code and clipboard classification still require explicit regression tests and careful logging boundaries.
