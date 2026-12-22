# ADR 0006: Screen capture without a second window toolkit

- Status: Accepted
- Date: 2026-12-22

## Context

The user captures parts of the screen many times a day, sometimes to point at something in them. Tools for this stay in memory all day for something that lasts seconds. EskaisRun already keeps images in its clipboard history, so it only lacks the capture.

## Decision

Three built-in commands, each with its own global shortcut and alias:

- **Screenshot Area** copies the selection as soon as the mouse button goes up.
- **Screenshot and Annotate** first offers arrows, boxes, a pen, text, hiding parts and a note. `Enter` copies.
- **Copy Text from Screen** copies only the text in the selection ([ADR 0007](0007-text-in-images.md)).

Dragging selects an area and a click selects the window under the pointer, or the whole screen on the desktop.

The overlay is a plain Win32 window that shows a copy of the screen, drawn by a few hundred lines of our own code on whole numbers. It is not a Rune window: a window over every screen would need its own drawing surfaces next to the copy.

- The overlay, its thread and its copy of the screen exist only during a capture.
- Only what changes between two mouse moves is drawn again.
- Hidden parts are filled with a solid colour. Blurred or pixelated text can be recovered.
- The note is for whoever receives the picture, often an agent. It goes below the picture as part of it, because most programs paste either a picture or a text, not both.
- On HDR screens an ordinary copy is exact for ordinary windows, but shows HDR content too bright and loses everything above 80 nits. A second copy through Direct3D corrects it. It runs in a process of its own, because Direct3D left some 30 MB in the launcher after each capture. It only starts while a screen is in HDR mode, and sends back only the selected part.
- What is selected and drawn is decided by code that knows nothing about windows, so tests cover it.

## Consequences

- Nothing is added to the memory of a hidden launcher. During a capture it grows by four bytes per pixel of every screen.
- Opening takes as long as Windows needs to copy the screen; drawing it is a small part.
- With something brighter than white in the selection, white itself becomes slightly darker (about `#E7E7E7`) to make room. Other captures keep their exact colours.
- A window is copied as it is on the screen, with whatever covers it.
- HDR screens that are rotated are copied as before.
- There is no scrolling capture or video.
