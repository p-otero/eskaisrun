# ADR 0007: Text in images is read by the engine of Windows

- Status: Accepted
- Date: 2026-12-22

## Context

A screenshot in the clipboard history could only be found by its size, its label or the program it came from. Often what the user remembers, or needs, is what it says.

## Decision

Use `Windows.Media.Ocr`, which comes with Windows and reads the languages the user has installed.

- Every image that enters the history is read once, in the background. The text is kept next to the image in the local database, and goes away with it. Images from earlier versions are read when the program starts.
- Search looks in that text. `Ctrl+T` copies it.
- **Copy Text from Screen** reads a part of the screen and copies its text without keeping the picture.
- The engine runs in a process of its own, like the HDR copy of [ADR 0006](0006-screen-capture.md). It ends a second after the last image, so the launcher never carries the engine.
- Pictures up to 4000 pixels are read at twice their size, because the engine misses accents in small letters.
- Nothing leaves the computer. Images that password managers mark as private never enter the history, so they are not read.

## Consequences

- No new dependency and no model to download.
- Without a language pack that can read text, images stay unread and the status bar says why.
- The engine makes mistakes, mostly in web addresses and symbols: `v0.2.1` can come back as `v@.2.1`.
