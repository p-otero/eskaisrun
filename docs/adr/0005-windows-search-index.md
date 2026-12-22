# ADR 0005: File search over the Windows Search index

- Status: Accepted
- Date: 2026-12-22

## Context

ADR 0002 left Windows file search to Everything. Everything finds any file on a disk, but the user has to install it and keep it running, and its index takes about 100 MB of memory per million files. EskaisRun exists to use less memory than its alternatives.

Windows already keeps an index of the user folders for its own search.

## Decision

Search Files is a built-in command with its own view, like Clipboard History, so it can have a global shortcut and an alias. It asks the Windows Search index through its OLE DB provider.

- Queries run on their own thread. Only the last query typed is sure to be answered.
- The connection opens with the view and closes with it, because the provider takes several megabytes while it is loaded.
- Words match any part of the file name. The order favours names that start with the query, then the most recently changed files.
- Opening a file always waits for the results of the current query.

## Consequences

- There is nothing to install and nothing to keep in memory.
- Only indexed folders are searched. The user chooses them in the Windows settings, under "Searching Windows".
- When the service is off, the view says so. CI machines do not run it, so the test that reads a real index is manual.
- Everything can still be added behind the same `FileEntry` list if searching every disk turns out to matter.
