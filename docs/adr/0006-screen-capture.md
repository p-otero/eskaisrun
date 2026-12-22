# ADR 0006: Screen capture without a second window toolkit

- Status: Accepted
- Date: 2026-12-22

## Context

The user captures parts of the screen many times a day, sometimes to point at something in them. Tools for this stay in memory all day for something that lasts seconds. EskaisRun already keeps images in its clipboard history, so it only lacks the capture.

## Decision

Two built-in commands, each with its own global shortcut and alias:

- **Screenshot Area** copies the selection as soon as the mouse button goes up.
- **Screenshot and Annotate** first offers arrows, boxes, a pen, text and hiding parts. `Enter` copies.

The overlay is a plain Win32 window that shows a copy of the screen, drawn by a few hundred lines of our own code on whole numbers. It is not a Rune window: a window over every screen would need its own drawing surfaces next to the copy.

- The overlay, its thread and its copy of the screen exist only during a capture.
- Only what changes between two mouse moves is drawn again.
- Hidden parts are filled with a solid colour. Blurred or pixelated text can be recovered.
- What is selected and drawn is decided by code that knows nothing about windows, so tests cover it.

## Consequences

- Nothing is added to the memory of a hidden launcher. During a capture it grows by four bytes per pixel of every screen.
- Opening takes as long as Windows needs to copy the screen; drawing it is a small part.
- HDR screens are copied as Windows converts them, so their colours can look washed out.
- There is no scrolling capture, window picking or video.
