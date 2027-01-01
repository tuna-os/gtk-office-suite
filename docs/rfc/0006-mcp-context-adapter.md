# RFC-0006: a local, read-only MCP document-context adapter (evaluation)

Status: evaluation with a prototype (#1786). Letters serves the adapter while
the user shares a tab ("Share with Local Agent"). No real external MCP client
has run against it, and agreement with the window is not yet shown.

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
  (0700) directory under `$XDG_RUNTIME_DIR/app/org.tunaos.letters/`, and runs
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
  directories) and non-files, apart from the two system links named under
  "Sharing from Letters", which the app resolves first; every call re-validates it, so revoking,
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

## Not done / open

- The acceptance item "context agrees with the actual GUI document" is **not**
  shown: it needs a GUI test that compares the answer with the window.
- Tables and Decks have no `ContextSource` and share nothing.
- Letters' source shares only the selected characters when there is a
  selection (no tables). Footnote texts, text boxes, headers and footers are
  not shared. Neither is text marked as a tracked deletion (tracked insertions
  are). Paragraph breaks are not tracked, so a deletion across one keeps it.
- No run against a real external MCP client; the prototype is tested over
  in-memory pipes and a temporary Unix socket with hand-written JSON-RPC.
- Only the MCP stdio basics are implemented (`initialize`, `ping`,
  `tools/list`, `tools/call`). Version negotiation is not.
- Mutation stays out. Any later tool needs its own design: edits applied
  through the live model as one undo step, checked against `expected_revision`,
  attributed to the agent, and refused on a read-only or commenter role.
