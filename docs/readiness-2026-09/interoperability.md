## Bind the existing compatibility model to actual open/save paths

September audit at `e7e4df6`. Use this issue as the execution owner; related #316/#386 and existing PR #317 are context. suite-common-core already has CompatibilityReport, validate_save and opaque-package helpers. The missing proof is their use in the live app paths, not the existence of another policy document.

Architecture: readers return complete semantic document state plus source-package context and a structured compatibility report. The document session retains all three. A save planner computes target-format loss, blocks MustPreserve failures, requires explicit confirmation for admitted loss, and preserves opaque parts only when relationships/content types remain valid. A writer cannot bypass that decision.

- [x] Trace each GUI Open/Save/Save As/recovery/export path to the compatibility boundary.
      [`docs/SAVE-PATHS.md`](../SAVE-PATHS.md) (#1273) lists every call, in all three apps, to the functions that read
      or write a document. For each it gives the path that reaches it, how it treats the format's losses (asks, a
      recovery snapshot, an export, or a read whose losses the save asks about) and the test behind it.
      `tests/test_save_paths.py` fails on a call the page doesn't list, and on a row marked `asks` whose call isn't
      inside the loss question's save closure. The trace found **the Decks close guard's Save writing around the
      question**; it asks now (`DecksUnsupportedContentSmoke.test_the_close_guards_save_asks_too`). It also found that the
      Open dialog and drag-and-drop have no journey in any app, and that a drop replaces a document with unsaved
      changes (#1316).
- [x] Define exact readable/writable formats per app; prohibit overwriting CSV/ODS with XLSX bytes (#439).
      [`docs/FORMATS.md`](../FORMATS.md) lists, per app, each format's extensions, MIME type and whether it opens
      and saves. Each core crate declares the same list once (`letters_core::save::FORMATS`,
      `tables_core::io::FORMATS`, `decks_core::FORMATS`, of `suite_common_core::file_formats::FileFormat`). The
      Open dialogs build their filters from it (`suite_common::file_dialogs::open_filters`), and a test in each
      crate fails when the page or the app's desktop entry says otherwise. Declaring it found four disagreements:
      **Decks wrote PowerPoint bytes under any name that wasn't `.odp`**, so a Save As to `talk.key` misdescribed
      the file; it now refuses, as Letters does
      (`decks_core::format_tests::a_save_under_an_unknown_extension_is_refused_and_writes_nothing`). Tables' loader
      sent `.xlsb`, a binary container, to the xlsx reader, which failed with "Cannot open file"; it now says Tables
      can't read `.xlsb` (`an_xlsb_workbook_is_refused_with_the_reason`). Tables' Open dialog omitted `.xlsm` and
      `.tsv`, which it reads, and its desktop entry omitted `.xls`, `.xlsm` and `.tsv`. The CSV/ODS half is
      #1204's: a format Tables only reads is never overwritten with xlsx bytes (`TablesCsvSaveSmoke`,
      `TablesOdsSaveSmoke`, `TablesXlsSaveSmoke`, `tables-core/tests/it/save_capability.rs`).
- [x] Version fixtures with author/version, format, expected semantics, feature IDs and permitted losses.
      Each fixture set has a `fixtures.json` beside its files (#1275): per file, the authoring app and version, the
      format, the feature IDs it proves, the semantics the round trip checks, the losses it is permitted (each naming
      its issue; CommonMark example 150 was one until #1290 fixed it) and the tests that use it. Feature IDs are PARITY.md's own
      names: `<app>/<slug of the feature row>` or a render fixture PARITY.md cites, so the interop evidence table
      (#1276) can use the same IDs. `conformance/validate_fixtures.py` fails on a set with no manifest, a file with no
      entry or an entry with no file, a missing field, an unknown feature ID, a loss with no issue, or a `used_by` test
      that never names the fixture; `tests/test_fixture_manifests.py` runs it in the Python checks lane. Writing it
      found `tests/fixtures/*.md` unused by any test; `whole_markdown_fixtures_round_trip` now uses them.
- [x] Test supported text/styles/images/links/notes/geometry/formulas/sheet order in both directions through LibreOffice.
      [`docs/INTEROP-EVIDENCE.md`](../INTEROP-EVIDENCE.md) (#1276) has one row per feature, app and format, and two
      columns: ours → LibreOffice, and LibreOffice → ours (LibreOffice's bytes, never a same-format re-save of ours). Every
      cell cites a test, and `tests/test_interop_evidence.py` checks each one exists. The empty cells got new oracle
      tests: our docx's links into Writer's odt, a picture Writer places read from its docx, cell styles from Calc's
      own xlsx, and text and run styling read from Impress's pptx. Letters' odt had no image support at all; it now
      writes and reads pictures (#1292), so no cell is a gap. The Calc xlsx test records an upstream loss: LibreOffice 24.2 exports a themed
      workbook's font colour as `theme="1"` and reads it back black.
- [x] Verify opaque relationships/content types after unrelated edits; refuse unsafe partial pass-through.
      [`docs/OPAQUE-PARTS.md`](../OPAQUE-PARTS.md) (#1274) decides, for each kind of part an app doesn't model, whether a
      save carries it or asks about it. Custom XML, thumbnails, custom properties and ODF settings are carried by
      `suite_common::carry` through every save in all three apps. They go in with their content types, relationships or
      manifest entries, and the file is replaced once. Macros, embedded objects, SmartArt and charts are referenced from
      content the apps rewrite, so they go into the loss question instead; Letters gained that scan (`letters_core::loss`).
      Journeys: `tests/gui/test_smoke.py::LettersOpaquePartsSmoke`, `TablesOpaquePartsSmoke` and `DecksOpaquePartsSmoke`
      (open → edit → Ctrl+S, then the parts are byte-identical and `ooxml_package_problems` is empty), and
      `LettersUnreadContentSmoke`. Building the journeys found that adding the parts after the writer replaced the file
      left a moment when the file on disk had the edit without them; the save now writes once.
- [x] GUI cancel on a loss warning preserves original bytes and dirty state. **Letters** (#1206): every save
      (Ctrl+S, Save As, the close guard's Save All) builds the target format's `CompatibilityReport` from the
      document *before* writing and, when the format would drop something the document has, asks "Save as <format>?"
      with Cancel as the default. Cancel writes nothing and leaves the tab unsaved; "Save Anyway" writes, and later
      saves to the same path do not ask again. It used to write first and report afterwards ("Saved, with formatting
      this format cannot hold"), so the bytes were already gone when the user found out. Journey:
      `tests/gui/test_smoke.py::LettersLossWarningCancelSmoke::test_cancel_on_a_loss_warning_keeps_the_file_and_the_edit`
      (a bold run in a `.txt` file; on the old code it fails with the file overwritten). **Tables** (#1272) and
      **Decks** (`decks_core::loss`) ask the same way before a save drops content their writers can't hold (a macro
      project, a comment). `TablesLossQuestionSmoke` and `DecksUnsupportedContentSmoke` edit, press Ctrl+S, Cancel,
      and require the file's bytes unchanged and the close guard still asking about the edit
      (`assert_close_guard_asks`); then Save Anyway writes the edit. The Decks journey used to save a deck it had
      never edited, so it could not tell a Cancel that kept the edit from one that lost it; it adds a shape first
      and checks the saved file holds it.
- [x] Harden ZIP/XML/image readers with size/count/decompression limits and malformed/truncated corpus cases; retain
      minimized fuzz failures. **Limits are done**: `suite-common-core/src/zip_guard.rs` holds one set of bounds —
      member count, uncompressed bytes per member, and uncompressed bytes across the whole archive — and every package
      reader in the suite now reads through it (odt, odp, pptx, the three best-effort xlsx readers, and
      `OpaquePackage::capture`, which is the widest surface because it reads every member the format reader did not
      claim). Before this, all seventeen entry reads called `read_to_end`/`read_to_string` with no bound, so a
      40-kilobyte file could ask a reader for gigabytes. The bound comes from `Read::take` rather than the archive's
      declared size, because a bomb simply lies about that, and the buffer is grown incrementally rather than
      preallocated — preallocating from a declared size *is* the allocation the bomb is asking for.
      `letters-core/tests/it/hostile_packages.rs` and `decks-core/tests/it/hostile_packages.rs` build hostile archives in memory and assert the production
      readers refuse them, that an oversized *optional* part is skipped rather than fatal, and that ordinary documents
      still open.
      **Malformed/truncated corpus cases and retained minimized fuzz failures are done.**
      `{letters,decks,tables}-core/tests/malformed_inputs.rs` are deterministic, seeded, PR-lane harnesses: structural
      hostility cases (bounded deep nesting, truncation mid-element and mid-attribute, entity expansion, non-finite and
      out-of-range numeric attributes, thousands of objects or rules in one part) plus two mutation modes — the packaged
      bytes, and one part's XML repackaged into a valid archive so every seed reaches the parser rather than dying at
      the zip layer (measured: only 503 of 2,000 package mutations produced a readable archive). Each harness was
      verified to *detect* a panic by injecting one, because a no-panic test that cannot see a panic asserts nothing.
      It found **three real defects in `read_sheet_props_from_xlsx`** on its first run: `<col min="0">` and
      `<row r="0">` underflowed a 1-based to 0-based conversion (a panic in debug, `usize::MAX` in release, recording a
      nonsense hidden index), and `<col min="1" max="4294967295">` looped over the whole range — a hang rather than a
      crash, measured at over 30 seconds before being killed, now clamped to the grid's own limits
      (`SHEET_MAX_ROWS`/`SHEET_MAX_COLS`).
      Each crate has a `tests/crashes/` directory whose every file is replayed on every pull request: that is the
      retention mechanism, and the replay test prints its count so an empty directory cannot be mistaken for a missing
      wire. The libFuzzer lane grew from three targets to nine, adding odt, odp, ods, the three best-effort xlsx part
      readers, `markdown::parse` and `parse_master_shapes`; its temporary-file names now come from `NamedTempFile`
      rather than pid-plus-length, which collided between workers handling equal-length inputs and would have looked
      like a crash that did not reproduce.
      **The sanitizer and seed-corpus gaps are closed.** The nightly now runs `--sanitizer address`. The four core
      crates contain no `unsafe` at all, so `--sanitizer none` was defensible on its own terms — but what they hand
      attacker-controlled bytes to is not this suite's code: the decompression stack underneath is Rust
      reimplementations of C libraries and is `unsafe`-heavy (zlib-rs 451 occurrences, libbz2-rs-sys 142, lzma-rust2
      16, miniz_oxide 4), and a decompressor fed hostile input is the classic memory-safety target.
      The seed corpus is generated by this suite's own writers
      (`{letters,decks,tables}-core/examples/fuzz_seed_corpus.rs`) rather than committed as binaries: it cannot drift
      from what the writers produce, the generators are reviewable source, and each generator reads every seed back
      and exits non-zero if its own reader rejects one — verified by corrupting a seed and confirming the failure.
      The effect is not marginal. Measured at 200 runs per target, with and without the corpus:
      `letters_odt` 1814 vs 176 coverage, `tables_xlsx` 6883 vs 215, `decks_odp` 1783 vs 176 — roughly 10x to 32x.
      Without seeds libFuzzer never escaped 6-to-9-byte inputs, because a package needs a valid local header, central
      directory and CRC before a reader looks at any XML, and it does not reach that by chance in a bounded run.
      Seeds include the 652 vendored CommonMark examples for the markdown target. No crashes were found in any run.
      **Unbounded nesting runs out of process.** A stack overflow aborts rather than unwinding, so the in-process
      cases stop at 10,000 levels. `deep_nesting_neither_overflows_nor_crawls` in each
      `{letters,decks,tables}-core/tests/malformed_inputs.rs` starts its own test binary again as a child that reads
      documents nested 100,000 deep — odt spans, lists, sections and tables; docx tables, content controls and
      hyperlinks; Markdown quotes, lists, emphasis and links; odp spans, frames, groups and lists; pptx groups; xlsx
      unknown elements and rich text; ods spans — and fails when the child dies (an overflow) or overruns two minutes
      (super-linear work), naming the input it had reached. It was verified to detect an overflow by injecting one.
      Its first runs found three defects: **Decks aborted on a pptx slide of nested groups**, because its element trees
      (`shape_xml::Node`, `chart::El`) were searched, cloned and dropped by recursion; they now walk with their own
      stacks. **Letters aborted on 25 nested docx tables** on a 2 MiB thread, because rdocx parses a nested table by
      recursing at about 100 KB a level in a debug build: `docx::read` now refuses a package whose XML nests past
      256 (`zip_guard::check_xml_depth`, a scan that cannot recurse) and reads on a thread with 64 MiB of stack.
      **A Markdown paragraph of nested brackets took O(n²) to open**, four seconds for 40 KB, because runs were merged
      with `Vec::remove` in a loop; `model::merge_adjacent_runs` merges in one pass, in the docx reader and the model
      too. A fourth finding was not a crash: **docx tables nested in a cell lost their text** (#1419). The reader
      walked a cell's paragraphs and skipped its nested tables; it now reads a nested table's text into its outer
      cell, as the ODT reader does, and since the model has no nesting a save asks before it flattens one
      (`loss::content_a_save_drops` reports "Tables inside table cells", for docx and odt).
      `soffice_oracle.rs::a_nested_table_lo_wrote_keeps_its_text` reads the issue's LibreOffice-written file.
- [x] Treat missing oracle as failure in required interop/release lanes (REQUIRE_SOFFICE=1), never as observed compatibility.
      `tests/test_oracle_lanes.py` (PR lane) finds every test target that starts `soffice` from the sources and checks
      that each one panics instead of skipping when `REQUIRE_SOFFICE` is set, that every workflow step running one sets
      `REQUIRE_SOFFICE: "1"`, and that the pull-request `test` lane, which has no LibreOffice, excludes each of them
      from the evidence it offers (`conformance/lanes.json`). Verified to fail when the variable is removed from the
      nightly oracle step.
- [x] Promote a format feature only when model, live journey and independent-reader evidence all exist.
      `conformance/validate_parity.py` E6, run against the base branch's PARITY.md on every pull request: a row that
      turns green, or arrives green, and is a format feature (its evidence cites I2–I4, or its name is a file format or
      a save, load or round trip) must cite the model (I1 or a `*-core/` path), a live journey (I6 or a `tests/gui/`
      path) and an independent reader (I3/I4, `lo_parity` or `soffice_oracle`). Instrument ranges such as `I1–I5`
      count as each instrument in them. Tests: `tests/test_validate_parity.py::test_e6_*`. The rule governs promotion,
      so rows green before it are not re-judged; several (Headings, for one) cite no journey, and PARITY.md says so
      beside the rule rather than letting the rule imply they were checked.

Depends on #436/#437 and #354; feeds #438/#439/#440 and the capability ledger #441.
