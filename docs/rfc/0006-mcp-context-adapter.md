# RFC-0006: a local, read-only MCP document-context adapter (evaluation)

Status: evaluated with a prototype (#1786). Letters, Tables and Decks serve
the adapter while the user shares a saved document ("Share with Local Agent"). A
GUI journey compares what a client reads with the window. The smoke lane also
runs the official MCP Python SDK client pinned at `mcp==2.4.1`; its CI result
is the evidence for that client path.

## What was evaluated

Frostnotes' MCP server (`internal/mcpserver`, at f334af5) registers read and
write tools separately, has a read-only option, and attributes agent writes.
Three ideas carry over; one does not.

| Frostnotes idea | Here |
| --- | --- |
| Read tools registered apart from write tools; read-only option | Adopted, tightened: the prototype has **no** write tools. A mutation tool is a separate design (below). |
| Agent writes attributed to the agent | Deferred with mutation. Office would route them through the live model, undo and collab revision identity (`suite-collab`), not through files. |
| Bounded edit operations on Markdown text | Not applicable: Office documents are not Markdown files. |
| Server reads the notes directory | **Rejected.** The adapter never opens a document file. |

## Design

- **Transport:** stdio to the client, a Unix socket to the app. An external MCP
  client spawns its own stdio server, so it cannot use the running app's
  stdio. The client starts a small relay (`suite_context_mcp::relay`) that
  copies bytes between its stdio and the app's socket, and opens no document.
  The app listens only while a document is shared, on a socket in a user-only
  (0700) directory under `$XDG_RUNTIME_DIR/app/org.tunaos.<app>/`, and runs
  `serve` on each accepted connection. There is no network listener, no remote
  endpoint, no new Flatpak permission and no external model call. The crate
  depends on `serde_json` alone.
- **Who can connect:** any process of the same user can connect while sharing
  is on; the socket does not tell the chosen agent from another program.
  Revoking or stopping the share must close the socket and every connection
  accepted on it, not only refuse later calls.
- **Off by default:** `Config::default().enabled == false`; `serve` returns
  `Disabled` before reading a byte. No background discovery: the adapter has no
  way to enumerate documents.
- **Explicit grant:** the agent never supplies a path. The user's action
  ("share this document with my agent") builds a `Grant` from the path the
  app already holds. `Grant::new` refuses symlinks (including symlinked parent
  directories) and non-files, apart from the system-created document-portal
  and `/home` links, which the app resolves first; every call re-validates it, so revoking,
  replacing the file with a link, or closing/switching the document fails
  closed (`selection_revoked`, `selection_invalid`, `document_not_open`).
- **Live model, not the file:** content comes from `ContextSource`, implemented
  by the app over the same model the window renders, so unsaved edits are seen
  and the answer agrees with the GUI by construction. The app must implement it
  in the GTK-free core crates, reusing the extraction used for local AI
  (#548/#688) rather than a second extractor.
- **Revision snapshot:** every answer carries `revision` and `dirty`. A caller
  may pass `expected_revision`; a mismatch is `stale_revision`. The app's edit
  counter is the natural revision; for a collaborative document it would be the
  collab version heads.
- **Bounds:** 64 KiB per request line, 256 KiB of text, 10,000 table cells;
  cuts land on UTF-8 boundaries and set `truncated`.
- **Tools:** `office_get_metadata`, `office_get_context` (selection when there is
  one, otherwise the document), both `readOnlyHint`.

## Sharing from Letters

"Share with Local Agent" (`win.share-with-agent`, `letters/src/context_share.rs`)
is in the main menu. It is off at every start and never restored, shares the
tab that is current when it is turned on (one share at a time), and is not
offered for an untitled document. The share ends when it is turned off, when
that tab or its window closes, when a document is loaded into the tab, and on
Save As. The socket is
`$XDG_RUNTIME_DIR/app/org.tunaos.letters/context-mcp/context.sock`.

Two directories on the way to a document can be links that the system made and
the user cannot avoid. Letters resolves these two before it builds the grant
(`letters_core::context::grant_path`):

- `$XDG_RUNTIME_DIR/doc`: in the Flatpak, a file chosen outside the folders the
  app may read appears there, through the document portal.
- `/home`: a link to `var/home` on Fedora Atomic and other bootc systems.

A document reached through any other link is refused, also below these two.

A client starts the relay as its stdio MCP server. Natively:

```json
{"mcpServers": {"letters": {"command": "letters", "args": ["--mcp-relay"]}}}
```

With the Flatpak:

```json
{"mcpServers": {"letters": {"command": "flatpak",
  "args": ["run", "--command=letters", "org.tunaos.letters", "--mcp-relay"]}}}
```

The relay exits with an error on stderr when nothing is shared, so the user
turns sharing on before the client starts it, and restarts it after a share
ends.

## Sharing from Tables

Tables offers the same off-by-default "Share with Local Agent" switch for a
saved workbook. It shares the live workbook model, not its file: metadata
includes the file title, format, revision and dirty flag; context includes
bounded cell snapshots for each sheet. The share ends when switched off, the
window closes, another workbook is loaded into that window, or Save As changes
the granted file. Untitled workbooks are not offered.

The socket is
`$XDG_RUNTIME_DIR/app/org.tunaos.tables/context-mcp/context.sock`. A client
starts `tables --mcp-relay` (or its Flatpak equivalent), following the Letters
examples above with `tables` and `org.tunaos.tables`.

## Sharing from Decks

Decks offers the same off-by-default "Share with Local Agent" switch for a
saved presentation. It shares a bounded snapshot of the live presentation:
slide titles, text-box text and speaker notes. The share ends when switched
off, the window closes, a replacement presentation is loaded, or Save As
changes the granted file. Untitled presentations are not offered.
As with Letters and Tables, the document-portal and `/home` system links are
resolved before the grant; other symbolic links are refused.

The socket is
`$XDG_RUNTIME_DIR/app/org.tunaos.decks/context-mcp/context.sock`. A client
starts `decks --mcp-relay` (or its Flatpak equivalent), following the Letters
examples above with `decks` and `org.tunaos.decks`.

## Agreement with the window

`LettersLocalAgentShareSmoke` (`tests/gui/test_smoke.py`, in the smoke lane)
turns sharing on from the main menu and compares client answers with what
AT-SPI reads from the window. The existing hand-written JSON-RPC client starts
`letters --mcp-relay` as a separate process and checks:

- the text is the text the page shows;
- text typed and not saved is in the next answer, with a higher `revision` and
  `dirty` true, and the earlier revision is then `stale_revision`;
- with part of the text selected, the answer carries only that selection;
- after sharing is turned off, the open client gets nothing more and a new
  relay exits with an error.

When `GUI_MCP_SDK_PATH` is set, the same journey also runs
`tests/gui/mcp_sdk_client.py` with the official MCP Python SDK (`mcp==2.4.1`).
That client negotiates the protocol version, lists tools and calls
`office_get_context`; the journey asserts the two tool names and that the
structured text matches the Letters page. The smoke lane installs this
pinned, hash-locked SDK and enables that check. This describes configured
coverage, not an observed CI run.

## Not done / open

- The smoke lane checks the official MCP Python SDK pinned at `mcp==2.4.1`.
  The PR smoke result must confirm that configured SDK client step ran and
  passed.
- Letters' source shares only the selected characters when there is a
  selection (no tables). Footnote texts, text boxes, headers and footers are
  not shared. Neither is text marked as a tracked deletion (tracked insertions
  are). Paragraph breaks are not tracked, so a deletion across one keeps it.
- Only the MCP stdio basics are implemented (`initialize`, `ping`,
  `tools/list`, `tools/call`). `initialize` answers with the client's protocol
  version when it is 2025-06-18 or 2024-11-05, otherwise with 2025-06-18.
  JSON-RPC batches (which 2025-03-26 requires) get an "invalid request" error.
- Mutation stays out. Any later tool needs its own design: edits applied
  through the live model as one undo step, checked against `expected_revision`,
  attributed to the agent, and refused on a read-only or commenter role.
