// malformed_inputs.rs — what the ODT reader does with input built to break
// it, asserted rather than assumed.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// `docs/readiness-2026-09/interoperability.md` asks for "malformed/truncated
// corpus cases" and for minimized fuzz failures to be retained. This is the
// PR-lane half: deterministic, fast, and seeded, so a finding is a named
// seed rather than a rumour. The nightly libFuzzer half lives in `fuzz/`.
//
// These currently pass, and that is the point: the robustness was real but
// nothing asserted it, so nothing would notice it going away. A reader that
// starts panicking on a truncated file fails here, on the pull request that
// did it.
//
// The contract under test is narrow and deliberately not "it parses":
//
//   * No panic. A reader returning Err is a correct reader; a reader
//     unwinding is a crash the GUI cannot recover from.
//   * No hang. Each case is bounded, and a case that stops finishing shows
//     up as a CI timeout rather than as a green run.
//   * Nothing written outside the input. Covered by `hostile_packages.rs`.

use std::io::{Cursor, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use zip::write::SimpleFileOptions;

// ── seeded mutation ──────────────────────────────────────────────────
// The same explicit xorshift64* the stateful harnesses use, for the same
// reason: a seed must replay identically on any machine and any version of
// any dependency, which `rand` does not promise.

fn next(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545F491_4F6CDD1D)
}

/// Apply between one and eight byte-level edits to `base`.
///
/// Byte mutation of a ZIP is low-yield on its own — most edits break a CRC
/// or a header and the zip layer rejects the file before a parser sees it
/// — but it is the cheapest way to reach the reject paths themselves, which
/// is where an unwrap on a malformed header would live.
fn mutate(seed: u64, base: &[u8]) -> Vec<u8> {
    let mut s = seed | 1;
    let mut out = base.to_vec();
    for _ in 0..(next(&mut s) % 8) + 1 {
        if out.is_empty() {
            break;
        }
        let at = next(&mut s) as usize % out.len();
        match next(&mut s) % 4 {
            0 => out[at] = (next(&mut s) & 0xff) as u8,
            1 => out.truncate(at),
            2 => out.insert(at, (next(&mut s) & 0xff) as u8),
            _ => {
                let n = (next(&mut s) as usize % 32).min(out.len() - at);
                out[at..at + n].fill(0);
            }
        }
    }
    out
}

fn valid_odt() -> Vec<u8> {
    let doc = letters_core::model::Document::from_plain_text(
        "A letter with some text in it, long enough to have structure.",
    );
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().with_extension("odt");
    letters_core::odt::write(&doc, path.to_str().unwrap()).expect("write an odt");
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    bytes
}

/// Mutate the document XML and repackage it into a *valid* archive.
///
/// Mutating the packaged bytes directly leaves three quarters of the seeds
/// dying at the zip layer (measured: 503 of 2,000 produced a readable
/// archive), which tests the zip crate more than it tests this reader.
/// Repackaging guarantees every seed reaches the XML parser, which is where
/// this crate's own code is.
fn mutate_inside_package(seed: u64, xml: &str) -> Vec<u8> {
    let mutated = mutate(seed, xml.as_bytes());
    package(&String::from_utf8_lossy(&mutated))
}

fn read_without_unwinding(bytes: &[u8]) -> Result<(), String> {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    let path = file.path().to_str().unwrap().to_string();
    catch_unwind(AssertUnwindSafe(|| {
        let _ = letters_core::odt::read(&path);
    }))
    .map_err(|_| "reader panicked".to_string())
}

// ── structural hostility ─────────────────────────────────────────────
// A valid archive whose XML is the problem. This is the axis that matters:
// byte mutation rarely produces a well-formed package, so without these the
// XML paths are barely reached at all.

fn package(content: &str) -> Vec<u8> {
    let mut buffer = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
        writer.start_file("content.xml", SimpleFileOptions::default()).unwrap();
        writer.write_all(content.as_bytes()).unwrap();
        writer.finish().unwrap();
    }
    buffer
}

/// Each case names a way a document can be hostile rather than merely
/// broken. The depths and counts are bounded on purpose: an unbounded
/// version would be testing the machine, and a stack overflow aborts the
/// process rather than unwinding, so it cannot be caught here — it needs
/// the out-of-process libFuzzer lane.
fn hostile_documents() -> Vec<(String, String)> {
    let mut cases = Vec::new();

    for depth in [100usize, 1_000, 10_000] {
        let mut xml = String::from(
            "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\">\
             <office:body><office:text>",
        );
        xml.push_str(&"<text:span>".repeat(depth));
        xml.push('x');
        xml.push_str(&"</text:span>".repeat(depth));
        xml.push_str("</office:text></office:body></office:document-content>");
        cases.push((format!("nested-spans-{depth}"), xml));
    }

    cases.push((
        "truncated-mid-element".into(),
        "<office:document-content><office:body><office:text><text:p>a".into(),
    ));
    cases.push((
        "truncated-mid-attribute".into(),
        "<office:document-content><office:body><office:text><text:p style=\"".into(),
    ));
    cases.push(("empty".into(), String::new()));
    cases.push(("not-xml-at-all".into(), "\u{0}\u{1}\u{2}not xml".into()));

    // Entity expansion. quick-xml does not expand DTD entities, so this is
    // a regression guard on that property rather than a live hazard: swap
    // in a parser that does and this case is how you find out.
    cases.push((
        "billion-laughs".into(),
        "<!DOCTYPE d [<!ENTITY a \"aaaaaaaaaa\">\
         <!ENTITY b \"&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;\">\
         <!ENTITY c \"&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;\">\
         <!ENTITY d \"&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;\">]>\
         <office:document-content><office:body><office:text>\
         <text:p>&d;</text:p></office:text></office:body></office:document-content>"
            .into(),
    ));

    // Numbers a reader might parse, index with, or allocate from.
    for value in ["999999999999999999999", "-1", "NaN", "1e400", "18446744073709551616", "0"] {
        cases.push((
            format!("outline-level-{value}"),
            format!(
                "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\">\
                 <office:body><office:text>\
                 <text:h text:outline-level=\"{value}\">heading</text:h>\
                 </office:text></office:body></office:document-content>"
            ),
        ));
    }

    let attributes: String = (0..20_000).map(|i| format!(" a{i}=\"v\"")).collect();
    cases.push((
        "twenty-thousand-attributes".into(),
        format!(
            "<office:document-content{attributes}><office:body><office:text>\
             <text:p>x</text:p></office:text></office:body></office:document-content>"
        ),
    ));

    // Cells all claiming the same coordinates — the shape of #532, arriving
    // from a file rather than from an editing command.
    let cells = "<table:table-cell><text:p>x</text:p></table:table-cell>".repeat(500);
    cases.push((
        "five-hundred-cells-in-one-row".into(),
        format!(
            "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:table=\"tb\">\
             <office:body><office:text><table:table><table:table-row>{cells}\
             </table:table-row></table:table></office:text></office:body>\
             </office:document-content>"
        ),
    ));

    // A list level written as an empty element has no end tag, so the level
    // it names stayed set after its list style closed. Text properties in a
    // later list style with fewer levels then indexed past them.
    cases.push((
        "a list level that outlives its list style".to_string(),
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:style=\"s\">\
         <office:automatic-styles>\
         <text:list-style style:name=\"B\"><text:list-level-style-bullet text:level=\"1\"/></text:list-style>\
         <text:list-level-style-bullet text:level=\"5\"/>\
         <text:list-style style:name=\"B\"><style:text-properties style:font-name=\"F\"/></text:list-style>\
         </office:automatic-styles>\
         <office:body><office:text><text:p>x</text:p></office:text></office:body>\
         </office:document-content>"
            .to_string(),
    ));

    cases
}

/// A package with a `styles.xml` beside a plain `content.xml`: headers,
/// footers and page styles are read from there.
fn package_with_styles(styles: &str) -> Vec<u8> {
    let mut buffer = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
        writer.start_file("content.xml", SimpleFileOptions::default()).unwrap();
        writer
            .write_all(
                b"<office:document-content xmlns:office=\"o\" xmlns:text=\"t\">\
                  <office:body><office:text><text:p>x</text:p></office:text></office:body>\
                  </office:document-content>",
            )
            .unwrap();
        writer.start_file("styles.xml", SimpleFileOptions::default()).unwrap();
        writer.write_all(styles.as_bytes()).unwrap();
        writer.finish().unwrap();
    }
    buffer
}

/// Hostile `styles.xml` parts, as [`hostile_documents`] is for the content.
fn hostile_styles() -> Vec<(String, String)> {
    // A header table's cell spanning more columns than a usize can count
    // on from its own column: the sum wrapped (or overflowed, in a debug
    // build) and the slice of column widths was taken backwards.
    let spans = ["18446744073709551615", "18446744073709551614", "9223372036854775808", "3"];
    spans
        .iter()
        .map(|span| {
            (
                format!("a header table cell spanning {span} columns"),
                format!(
                    "<office:document-styles xmlns:office=\"o\" xmlns:text=\"t\" xmlns:style=\"s\" xmlns:table=\"tb\">\
                     <office:automatic-styles><style:style style:name=\"C1\" style:family=\"table-column\">\
                     <style:table-column-properties style:column-width=\"3cm\"/></style:style></office:automatic-styles>\
                     <office:master-styles><style:master-page style:name=\"Standard\"><style:header>\
                     <table:table table:name=\"T\"><table:table-column table:style-name=\"C1\" table:number-columns-repeated=\"2\"/>\
                     <table:table-row><table:table-cell><text:p>a</text:p></table:table-cell>\
                     <table:table-cell table:number-columns-spanned=\"{span}\"><text:p>b</text:p></table:table-cell>\
                     </table:table-row></table:table>\
                     </style:header></style:master-page></office:master-styles></office:document-styles>"
                ),
            )
        })
        .collect()
}

// ── tests ────────────────────────────────────────────────────────────

#[test]
fn a_hostile_document_is_an_error_not_a_crash() {
    let mut panicked = Vec::new();
    for (name, content) in hostile_documents() {
        if read_without_unwinding(&package(&content)).is_err() {
            panicked.push(name);
        }
    }
    for (name, styles) in hostile_styles() {
        if read_without_unwinding(&package_with_styles(&styles)).is_err() {
            panicked.push(name);
        }
    }
    assert!(panicked.is_empty(), "the reader panicked on: {panicked:?}");
}

/// Fixed seeds run on every pull request. A seed that finds something is
/// added here, which is how a find becomes permanent.
const FIXED_SEEDS: u64 = 2_000;

/// A content.xml exercising the constructs the reader actually branches on,
/// so mutating it reaches styles, headings, lists, tables and spans rather
/// than only plain paragraphs.
const VALID_CONTENT_XML: &str = "<office:document-content xmlns:office=\"o\" \
    xmlns:text=\"t\" xmlns:table=\"tb\" xmlns:style=\"s\" xmlns:fo=\"f\">\
    <office:automatic-styles>\
    <style:style style:name=\"P1\" style:family=\"paragraph\">\
    <style:paragraph-properties fo:text-align=\"center\"/>\
    <style:text-properties fo:font-weight=\"bold\" fo:font-size=\"14pt\"/>\
    </style:style></office:automatic-styles>\
    <office:body><office:text>\
    <text:h text:outline-level=\"2\">A heading</text:h>\
    <text:p text:style-name=\"P1\">Styled <text:span>nested run</text:span> text</text:p>\
    <text:list><text:list-item><text:p>item</text:p></text:list-item></text:list>\
    <table:table><table:table-row>\
    <table:table-cell><text:p>r0c0</text:p></table:table-cell>\
    <table:table-cell><text:p>r0c1</text:p></table:table-cell>\
    </table:table-row></table:table>\
    <text:p>trailing paragraph</text:p>\
    </office:text></office:body></office:document-content>";

/// Mutations of the packaged bytes. Most are rejected by the zip layer,
/// which is itself worth covering: that rejection path is where a panic on
/// a malformed header would live.
#[test]
fn mutated_packages_are_errors_not_crashes() {
    let base = valid_odt();
    let mut panicked = Vec::new();
    for seed in 1..=FIXED_SEEDS {
        if read_without_unwinding(&mutate(seed, &base)).is_err() {
            panicked.push(seed);
            if panicked.len() > 4 {
                break;
            }
        }
    }
    assert!(panicked.is_empty(), "the reader panicked on seeds: {panicked:?}");
}

/// Mutations of the document XML, repackaged so every seed reaches the
/// parser. This is the half that exercises this crate rather than `zip`.
#[test]
fn mutated_document_xml_is_an_error_not_a_crash() {
    let xml = VALID_CONTENT_XML;
    let mut panicked = Vec::new();
    for seed in 1..=FIXED_SEEDS {
        if read_without_unwinding(&mutate_inside_package(seed, xml)).is_err() {
            panicked.push(seed);
            if panicked.len() > 4 {
                break;
            }
        }
    }
    assert!(panicked.is_empty(), "the reader panicked on seeds: {panicked:?}");
}

/// Every input under `tests/crashes/` is replayed.
///
/// This is the "retain minimized fuzz failures" mechanism: when the nightly
/// libFuzzer lane or a campaign seed finds a crash, the minimized input is
/// committed there and this test is what keeps it fixed. An empty directory
/// is a true statement about the present, not a gap — and the test says so
/// rather than passing silently, so nobody mistakes "no files" for "not
/// wired up".
#[test]
fn every_retained_crash_input_still_reads_without_panicking() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/crashes");
    let mut replayed = 0;
    let mut panicked = Vec::new();

    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "md") || path.is_dir() {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else { continue };
            replayed += 1;
            if read_without_unwinding(&bytes).is_err() {
                panicked.push(path.file_name().unwrap().to_string_lossy().to_string());
            }
        }
    }

    assert!(panicked.is_empty(), "retained crash inputs still panic: {panicked:?}");
    println!("replayed {replayed} retained crash input(s) from {}", dir.display());
}

/// The campaign-scale version, for the nightly. Ignored in the PR lane for
/// the same reason the stateful campaigns are: it answers "how often", not
/// "does this change break it".
#[test]
#[ignore = "campaign-scale; run from the nightly stress workflow"]
fn seed_campaign() {
    let base = valid_odt();
    let from: u64 = std::env::var("MALFORMED_SEED_BASE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let count: u64 = std::env::var("MALFORMED_SEED_COUNT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);

    let mut panicked = Vec::new();
    for seed in from..from + count {
        for (mode, bytes) in [
            ("package", mutate(seed, &base)),
            ("xml", mutate_inside_package(seed, VALID_CONTENT_XML)),
        ] {
            if read_without_unwinding(&bytes).is_err() {
                panicked.push(format!("{mode}/{seed}"));
            }
        }
        if panicked.len() > 9 {
            break;
        }
    }
    assert!(
        panicked.is_empty(),
        "{panicked:?} panicked — minimize one and commit it to tests/crashes/"
    );
    println!("{count} seeds × 2 mutation modes from seed {from}: no panics");
}

// ── unbounded nesting, out of process ─────────────────────────────────
// A stack overflow aborts the process instead of unwinding, so the bounded
// cases above stop at 10,000 levels and `catch_unwind` could not see past
// them. Here the readers run in a child process — this test binary again,
// with `DEEP_NESTING_CHILD` set — on 100,000 levels, far past what a
// recursive reader's stack holds, and the parent fails when the child dies,
// which is how an overflow shows, or overruns its budget, which is how
// super-linear work shows (#1206). `DEEP_NESTING_DEPTH` raises the depth.
//
// Its first run found the second: a Markdown paragraph of nested brackets
// took O(n²) to normalize, four seconds for a 40 KB file, because runs were
// merged with `Vec::remove` in a loop (`model::merge_adjacent_runs`).

const DEEP_NESTING_CHILD: &str = "DEEP_NESTING_CHILD";

fn depth() -> usize {
    std::env::var("DEEP_NESTING_DEPTH").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000)
}

fn nested(open: &str, close: &str, inner: &str, depth: usize) -> String {
    let mut xml = String::from(
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:table=\"ta\">\
         <office:body><office:text>",
    );
    xml.push_str(&open.repeat(depth));
    xml.push_str(inner);
    xml.push_str(&close.repeat(depth));
    xml.push_str("</office:text></office:body></office:document-content>");
    xml
}

/// Runs only as the child `deep_nesting_neither_overflows_nor_crawls` starts.
#[test]
#[ignore = "the child process of deep_nesting_neither_overflows_nor_crawls"]
fn deep_nesting_child() {
    if std::env::var_os(DEEP_NESTING_CHILD).is_none() {
        return;
    }
    let depth = depth();
    let odt = [
        ("spans", nested("<text:span>", "</text:span>", "x", depth)),
        ("lists", nested("<text:list><text:list-item>", "</text:list-item></text:list>", "<text:p>x</text:p>", depth)),
        ("sections", nested("<text:section>", "</text:section>", "<text:p>x</text:p>", depth)),
        (
            "tables",
            nested(
                "<table:table><table:table-row><table:table-cell>",
                "</table:table-cell></table:table-row></table:table>",
                "<text:p>x</text:p>",
                depth,
            ),
        ),
    ];
    for (name, xml) in odt {
        eprintln!("reading odt {name}");
        let _ = read_without_unwinding(&package(&xml));
    }
    let docx_body = |open: &str, close: &str, inner: &str| {
        format!(
            "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{}{}{}</w:body></w:document>",
            open.repeat(depth),
            inner,
            close.repeat(depth)
        )
    };
    for (name, document) in [
        ("tables", docx_body("<w:tbl><w:tr><w:tc>", "</w:tc></w:tr></w:tbl>", "<w:p><w:r><w:t>x</w:t></w:r></w:p>")),
        ("content controls", docx_body("<w:sdt><w:sdtContent>", "</w:sdtContent></w:sdt>", "<w:p><w:r><w:t>x</w:t></w:r></w:p>")),
        ("hyperlinks", docx_body("<w:p>", "</w:p>", "").replace("<w:p></w:p>", &format!(
            "<w:p>{}<w:r><w:t>x</w:t></w:r>{}</w:p>", "<w:hyperlink>".repeat(depth), "</w:hyperlink>".repeat(depth)))),
        // #2606: content controls that are many, not deep. Each was searched
        // for to the end of the part, and the part copied for each one
        // changed. A comment holds as many nested tags as it likes: the
        // depth limit counts elements, and these passes read text.
        ("empty content controls", docx_body("", "", &format!("{}<w:p/>", "<w:sdt></w:sdt>".repeat(depth)))),
        ("content control tags in a comment", docx_body("", "", &format!(
            "<!--{}{}--><w:p/>", "<w:sdt>".repeat(depth), "</w:sdt>".repeat(depth)))),
        ("content control tags around one long blank", docx_body("", "", &format!(
            "<!--{}<w:sdtContent>{}</w:sdtContent>{}--><w:p/>", "<w:sdt>".repeat(depth), " ".repeat(depth * 16), "</w:sdt>".repeat(depth)))),
        ("cell controls, then empty ones", docx_body("", "", &format!(
            "<!--{}{}--><w:p/>", "<w:sdt><w:sdtContent><w:tc></w:tc></w:sdtContent></w:sdt>".repeat(depth * 3), "<w:sdt></w:sdt>".repeat(depth * 3)))),
        ("a content control of many texts", docx_body("", "", &format!(
            "<!--<w:sdt><w:sdtContent>{}</w:sdtContent></w:sdt>--><w:p/>", "<w:t>x</w:t>".repeat(depth * 2)))),
    ] {
        eprintln!("reading docx {name}");
        read_docx_without_unwinding(&docx_with_document(&document));
    }
    for (name, markdown) in [
        ("block quotes", format!("{}x\n", ">".repeat(depth))),
        ("lists", (0..depth / 100).map(|i| format!("{}- x\n", "  ".repeat(i))).collect::<String>()),
        ("emphasis", format!("{}x{}", "*".repeat(depth), "*".repeat(depth))),
        ("links", format!("{}x{}", "[".repeat(depth), "](u)".repeat(depth))),
    ] {
        eprintln!("reading markdown {name}");
        let _ = catch_unwind(AssertUnwindSafe(|| letters_core::markdown::parse(&markdown)));
    }
    eprintln!("deep nesting: all read");
}

/// #2696: a header part of many paragraphs. Each paragraph's box and
/// table cell were found by searching the whole part before it, so the
/// read took time as the square of the paragraphs: 64,000 one-letter
/// paragraphs, a 20 KB file, took a minute. The three shapes are plain
/// paragraphs, all of them in the one cell of a gridded table, and
/// paragraphs after a comment that holds a box's tags (only a reader of
/// raw text sees those).
#[test]
fn many_header_paragraphs_do_not_crawl() {
    let n = 32_000;
    let para = "<w:p><w:r><w:t>a</w:t></w:r></w:p>";
    let header = |body: String| {
        format!(
            "<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
             xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\">{body}</w:hdr>"
        )
    };
    for (name, part) in [
        ("paragraphs", header(para.repeat(n))),
        (
            "paragraphs in one cell",
            header(format!(
                "<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w=\"9000\"/></w:tblGrid><w:tr><w:tc>{}</w:tc></w:tr></w:tbl><w:p/>",
                para.repeat(n)
            )),
        ),
        ("paragraphs after a comment with box tags", header(format!("<!--<wp:anchor><w:txbxContent>-->{}", para.repeat(n)))),
    ] {
        let docx = docx_with_header(&part);
        let started = std::time::Instant::now();
        read_docx_without_unwinding(&docx);
        let took = started.elapsed();
        eprintln!("{name}: {took:?}");
        // Linear, this is well under a second even unoptimised; the
        // quadratic reader took minutes.
        assert!(took < std::time::Duration::from_secs(20), "{name}: {n} header paragraphs took {took:?}");
    }
}

/// #2782: a header part that repeats one tag, or sits under one long
/// style. `many_header_paragraphs_do_not_crawl` holds many paragraphs;
/// these are the other things a part can have many of, and each took time
/// as the square of the part: the cells of one row (64,000 of them, a
/// 12 KB file, took 70 s), a table's margins asked for each cell, the
/// tags of one paragraph that begin like a paragraph's, its text boxes,
/// its runs, and a style's definition read again for each paragraph that
/// has it.
#[test]
fn a_header_of_one_repeated_thing_does_not_crawl() {
    let header = |body: String| {
        format!(
            "<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
             xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\">{body}</w:hdr>"
        )
    };
    let n = 128_000;
    let para = "<w:p><w:r><w:t>a</w:t></w:r></w:p>";
    let row = |table_properties: &str, columns: usize, cells: String| {
        format!(
            "<w:tbl>{table_properties}<w:tblGrid>{}</w:tblGrid><w:tr>{cells}<w:tc>{para}</w:tc></w:tr></w:tbl><w:p/>",
            "<w:gridCol w:w=\"10\"/>".repeat(columns)
        )
    };
    let long_style = format!(
        "<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/>{}</w:style></w:styles>",
        " ".repeat(n * 15)
    );
    for (name, part, styles) in [
        ("cells of one row, written bare", header(row("<w:tblPr/>", 1, "<w:tc></w:tc>".repeat(n))), None),
        ("cells of one row, with an attribute", header(row("<w:tblPr/>", 1, "<w:tc a=\"\"></w:tc>".repeat(n))), None),
        (
            "cells in the grid, under long table margins",
            header(row(&format!("<w:tblPr><w:tblCellMar>{}</w:tblCellMar></w:tblPr>", " ".repeat(n * 10)), n / 2 + 1, "<w:tc></w:tc><w:tc ></w:tc>".repeat(n / 4))),
            None,
        ),
        ("tags that begin as a paragraph's does", header(format!("<w:p><w:r>{}<w:t>a</w:t></w:r></w:p>", "<w:ptab/>".repeat(n))), None),
        ("empty text boxes in one paragraph", header(format!("<w:p><w:r>{}<w:t>a</w:t></w:r></w:p>", "<w:txbxContent></w:txbxContent>".repeat(n))), None),
        ("runs opened in a comment", header(format!("<w:p><!--{}--><w:r><w:t>a</w:t></w:r></w:p>", "<w:r>".repeat(n))), None),
        ("paragraphs under one long style", header(para.repeat(n / 2)), Some(long_style.as_str())),
    ] {
        let docx = docx_with_header_and_styles(&part, styles);
        let started = std::time::Instant::now();
        read_docx_without_unwinding(&docx);
        let took = started.elapsed();
        eprintln!("{name}: {took:?}");
        // Read once, each takes a second or two unoptimised; the readers
        // that searched again for each took from half a minute to minutes.
        assert!(took < std::time::Duration::from_secs(20), "{name}: a header of {} bytes took {took:?}", part.len());
    }
}

/// A docx Letters wrote with a header, its header part replaced by `part`.
fn docx_with_header(part: &str) -> Vec<u8> {
    docx_with_header_and_styles(part, None)
}

/// The same, with `word/styles.xml` replaced by `styles` when there is one.
fn docx_with_header_and_styles(part: &str, styles: Option<&str>) -> Vec<u8> {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("header.docx");
    let mut doc = letters_core::Document::from_plain_text("x");
    doc.header = Some("h".into());
    letters_core::docx::write(&doc, &path).unwrap();
    let mut source = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut buffer = Vec::new();
    let mut replaced = false;
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
        for i in 0..source.len() {
            let mut entry = source.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name.starts_with("word/header") && name.ends_with(".xml") {
                bytes = part.as_bytes().to_vec();
                replaced = true;
            }
            if let Some(styles) = styles.filter(|_| name == "word/styles.xml") {
                bytes = styles.as_bytes().to_vec();
            }
            writer.start_file(name, SimpleFileOptions::default()).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    assert!(replaced, "the written docx has a header part");
    buffer
}

/// A docx Letters wrote, its `word/document.xml` replaced by `document`.
fn docx_with_document(document: &str) -> Vec<u8> {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deep.docx");
    letters_core::docx::write(&letters_core::Document::from_plain_text("x"), &path).unwrap();
    let mut source = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut buffer = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
        for i in 0..source.len() {
            let mut entry = source.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name == "word/document.xml" {
                bytes = document.as_bytes().to_vec();
            }
            writer.start_file(name, SimpleFileOptions::default()).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    buffer
}

fn read_docx_without_unwinding(bytes: &[u8]) {
    let mut file = tempfile::Builder::new().suffix(".docx").tempfile().unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    let path = file.path().to_str().unwrap().to_string();
    let _ = catch_unwind(AssertUnwindSafe(|| letters_core::docx::read(&path)));
}

#[test]
fn deep_nesting_neither_overflows_nor_crawls() {
    run_deep_nesting_child(std::time::Duration::from_secs(120));
}

/// Start `deep_nesting_child` in a process of its own and fail on its death
/// or on its overrunning `budget`, naming the input it had reached.
fn run_deep_nesting_child(budget: std::time::Duration) {
    use std::io::Read;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["deep_nesting_child", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env(DEEP_NESTING_CHILD, "1")
        .env_remove("RUST_MIN_STACK")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start the child");
    let mut stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if started.elapsed() > budget {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let text = reader.join().unwrap();
    let reached = text.lines().rfind(|l| l.starts_with("reading ")).unwrap_or("(nothing)");
    match status {
        None => panic!("deep nesting took over {budget:?}; it was {reached}"),
        Some(status) => {
            assert!(status.success(), "a reader died on deep nesting ({status}) {reached}");
            assert!(text.contains("deep nesting: all read"), "the child stopped early:\n{text}");
        }
    }
}

/// #2999: the hostile-layout case. Reading a file is not laying it out:
/// Pango places a tab by stepping from stop to stop from the layout's edge,
/// through the indent, and past the last stop it repeats the last gap. Both
/// numbers are the file's to state, so the case reads a file that states
/// them badly, builds what the renderer asks Pango for, and counts the stops
/// a line can cross. It times nothing.
#[test]
fn a_hostile_indent_and_tab_stops_do_not_multiply_the_stops_a_line_crosses() {
    use letters_core::layout::{paragraph_request, LayoutOptions};
    let content = "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:style=\"s\" xmlns:fo=\"f\">\
        <office:automatic-styles><style:style style:name=\"P1\" style:family=\"paragraph\">\
        <style:paragraph-properties fo:text-indent=\"3000000pt\"><style:tab-stops>\
        <style:tab-stop style:position=\"5000pt\"/><style:tab-stop style:position=\"5000.001pt\"/>\
        </style:tab-stops></style:paragraph-properties></style:style></office:automatic-styles>\
        <office:body><office:text><text:p text:style-name=\"P1\"><text:tab/>x</text:p></office:text></office:body>\
        </office:document-content>";
    let mut file = tempfile::Builder::new().suffix(".odt").tempfile().unwrap();
    file.write_all(&package(content)).unwrap();
    file.flush().unwrap();
    let doc = letters_core::odt::read(file.path().to_str().unwrap()).expect("the file reads");
    let p = doc.paragraphs.first().expect("a paragraph");
    assert_eq!((p.style.first_line_indent_pt, p.style.tab_stops_pt.len()), (3_000_000.0, 2), "the file states what the case is about");

    let opts = LayoutOptions::default();
    let box_w = 468.0;
    let req = paragraph_request(p, box_w, &opts);
    // Pango's units: 1024 to a point, 2^31 of them.
    let reach = (box_w + req.first_line_indent_pt.abs()).min(f64::from(i32::MAX) / 1024.0);
    let [.., a, b] = req.tab_stops.as_slice() else { panic!("{:?}", req.tab_stops) };
    let gap = ((b.pos_pt * 1024.0).round() - (a.pos_pt * 1024.0).round()) / 1024.0;
    let crossed = req.tab_stops.len() as f64 + ((reach - b.pos_pt) / gap).max(0.0);
    assert!(crossed <= 4096.0, "a line can cross {crossed} stops");
}

/// #2999: a table's grid is as wide as its longest row and as tall as its
/// row count, so one long row and many one-cell rows state the product of
/// the two in positions. The case reads such a file, lays it out and counts
/// the cell boxes. It times nothing.
#[test]
fn a_hostile_table_grid_does_not_multiply_the_boxes_the_layout_places() {
    use letters_core::layout::{layout, Item, LayoutOptions, MonoShaper};
    let n = 300;
    let cell = "<table:table-cell><text:p>x</text:p></table:table-cell>";
    let content = format!(
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:table=\"ta\">\
         <office:body><office:text><table:table><table:table-row>{}</table:table-row>{}</table:table>\
         </office:text></office:body></office:document-content>",
        cell.repeat(n),
        format!("<table:table-row>{cell}</table:table-row>").repeat(n)
    );
    let mut file = tempfile::Builder::new().suffix(".odt").tempfile().unwrap();
    file.write_all(&package(&content)).unwrap();
    file.flush().unwrap();
    let doc = letters_core::odt::read(file.path().to_str().unwrap()).expect("the file reads");
    let held = doc.paragraphs.iter().filter(|p| p.style.table_cell.is_some()).count();
    assert_eq!(held, 2 * n, "the file states what the case is about");

    let tree = layout(&doc, &LayoutOptions::default(), &mut MonoShaper);
    let boxes = tree.pages.iter().flat_map(|p| &p.items).filter(|i| matches!(i, Item::Cell { .. })).count();
    // The full grid would be (n + 1) x n = 90,300.
    assert!(boxes <= 9 * held, "{boxes} cell boxes for {held} cells");
}

/// A document of one table row the file states as 600cm tall, `rows`
/// times, its cell holding `lines` paragraphs of `x`, on a page 1pt tall.
fn tall_rows_on_a_tiny_page(rows: usize, lines: usize) -> letters_core::Document {
    let row = format!(
        "<table:table><table:table-row table:style-name=\"R\"><table:table-cell>{}</table:table-cell></table:table-row></table:table>",
        "<text:p>x</text:p>".repeat(lines)
    );
    let content = format!(
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:table=\"ta\" xmlns:style=\"s\">\
         <office:automatic-styles><style:style style:name=\"R\" style:family=\"table-row\">\
         <style:table-row-properties style:min-row-height=\"600cm\"/></style:style></office:automatic-styles>\
         <office:body><office:text>{}</office:text></office:body></office:document-content>",
        row.repeat(rows)
    );
    let mut file = tempfile::Builder::new().suffix(".odt").tempfile().unwrap();
    file.write_all(&package(&content)).unwrap();
    file.flush().unwrap();
    let mut doc = letters_core::odt::read(file.path().to_str().unwrap()).expect("the file reads");
    // The reader takes the page from styles.xml; state it on the model.
    doc.page = Some(letters_core::model::PageGeometry { height_pt: 1.0, ..Default::default() });
    doc
}

/// #3655: a file states its page's size, and a table row splits into as
/// many pieces as the body of that page goes into it: five 600cm rows on a
/// 1pt page made 85,000 pages. The case counts the pages. It times nothing.
#[test]
fn a_hostile_page_size_does_not_multiply_the_pages_a_tall_row_splits_into() {
    use letters_core::layout::{layout, LayoutOptions, MonoShaper};
    let pages = layout(&tall_rows_on_a_tiny_page(5, 1), &LayoutOptions::default(), &mut MonoShaper).pages.len();
    // Five rows of 17,008pt, each piece counting as at least 12pt of them.
    assert!(pages <= 7_200, "{pages} pages for five rows");
}

/// #3655: on a tiny page a piece of a split row counts as at least 12pt of
/// its height, and one holding a taller line as all of that line.
#[test]
fn a_tall_line_on_a_tiny_page_counts_its_whole_height() {
    use letters_core::layout::{layout, LayoutOptions, MonoShaper};
    let mut doc = tall_rows_on_a_tiny_page(1, 100);
    for run in doc.paragraphs.iter_mut().flat_map(|p| &mut p.runs) {
        run.style.font_size_hp = Some(200);
    }
    let pages = layout(&doc, &LayoutOptions::default(), &mut MonoShaper).pages.len();
    // 100 lines of over 100pt use most of the row's 17,008pt.
    assert!(pages <= 700, "{pages} pages");
}

/// #3655: bounding a tiny page must not move where lines go on a small real
/// one. A 9mm label with 2mm margins has 14pt of text height: one line a
/// page, none past the page's edge.
#[test]
fn a_small_label_keeps_its_lines_on_its_pages() {
    use letters_core::layout::{layout, Item, LayoutOptions, MonoShaper};
    const MM: f64 = 72.0 / 25.4;
    let mut doc = letters_core::Document::from_plain_text(&"a line long enough to wrap on a narrow label\n".repeat(4));
    doc.page = Some(letters_core::model::PageGeometry {
        width_pt: 90.0 * MM,
        height_pt: 9.0 * MM,
        margin_top_pt: 2.0 * MM,
        margin_bottom_pt: 2.0 * MM,
        margin_left_pt: 2.0 * MM,
        margin_right_pt: 2.0 * MM,
        ..Default::default()
    });

    let mut lines = 0;
    for page in layout(&doc, &LayoutOptions::default(), &mut MonoShaper).pages {
        for item in page.items {
            if let Item::Line { top_pt, height_pt, .. } = item {
                lines += 1;
                assert!(top_pt + height_pt <= 9.0 * MM + 1e-6, "a line ends at {}pt", top_pt + height_pt);
            }
        }
    }
    assert!(lines >= 4, "{lines} lines");
}

/// The time to lay out one paragraph of `count` copies of `run`, bold on
/// every other one so each is a run of its own to Pango.
#[cfg(feature = "render")]
fn time_of_many_runs(
    run: &letters_core::model::Run,
    count: usize,
    alignment: letters_core::model::Alignment,
) -> std::time::Duration {
    time_of_many_runs_with_shrinking(run, count, alignment, false)
}

#[cfg(feature = "render")]
fn time_of_many_runs_with_shrinking(
    run: &letters_core::model::Run,
    count: usize,
    alignment: letters_core::model::Alignment,
    justify_shrinks: bool,
) -> std::time::Duration {
    use letters_core::layout::{layout, pango::PangoShaper, LayoutOptions};
    let mut doc = letters_core::Document::from_plain_text("x");
    doc.paragraphs[0].style.alignment = alignment;
    doc.justify_shrinks = justify_shrinks;
    doc.paragraphs[0].runs = (0..count)
        .map(|i| {
            let mut run = run.clone();
            run.style.bold = i % 2 == 0;
            run
        })
        .collect();

    let started = std::time::Instant::now();
    layout(&doc, &LayoutOptions::default(), &mut PangoShaper::new());
    started.elapsed()
}

/// #3655: Pango walks its attribute list to place an attribute that starts
/// before the last one in it, so the break rule at each `/`, added after the
/// runs' own attributes, cost the slashes times the runs: half a minute for
/// this paragraph, which the same text without `/` shapes in well under one.
#[cfg(feature = "render")]
#[test]
fn a_paragraph_of_very_many_runs_is_shaped_in_time() {
    use letters_core::model::{Alignment, Run};
    let took = time_of_many_runs(&Run::plain("a/"), 64_000, Alignment::Left);
    assert!(took < std::time::Duration::from_secs(12), "64,000 runs took {took:?}");
}

/// #3655: a justified line may shrink its spaces, each by an attribute of
/// its own. Added after the runs' attributes, each made Pango walk the
/// list (the spaces times the runs), and it reads them all again for every
/// line: 50s and more for this paragraph.
#[cfg(feature = "render")]
#[test]
fn a_justified_paragraph_of_very_many_runs_is_shaped_in_time() {
    use letters_core::model::{Alignment, Run};
    let took = time_of_many_runs(&Run::plain("a b "), 96_000, Alignment::Justify);
    assert!(took < std::time::Duration::from_secs(20), "96,000 runs took {took:?}");
}

/// #3655: Pango applies links, underlines and colours line by line, reading
/// the paragraph's whole list of them each time: 28s for these links.
#[cfg(feature = "render")]
#[test]
fn a_paragraph_of_very_many_linked_runs_is_shaped_in_time() {
    use letters_core::model::{Alignment, Run};
    let mut run = Run::plain("a b ");
    run.style.link = Some("http://example.org".into());
    let took = time_of_many_runs(&run, 64_000, Alignment::Left);
    assert!(took < std::time::Duration::from_secs(12), "64,000 runs took {took:?}");
}

/// #3655: each inline object was looked for from the paragraph's first run,
/// and placed by a Pango call that counts from its first char: 64s for these
/// footnote references.
#[cfg(feature = "render")]
#[test]
fn a_paragraph_of_very_many_inline_objects_is_shaped_in_time() {
    use letters_core::model::{Alignment, Run};
    let mut run = Run::plain("");
    run.style.footnote = Some(0);
    let took = time_of_many_runs(&run, 64_000, Alignment::Left);
    assert!(took < std::time::Duration::from_secs(15), "64,000 references took {took:?}");
}

/// #3655: a wrapped line that ends in a tab lays the paragraph out again,
/// up to 64 times however long it is: 27s for this one.
#[cfg(feature = "render")]
#[test]
fn a_paragraph_of_very_many_tabs_is_shaped_in_time() {
    use letters_core::model::{Alignment, Run};
    let took = time_of_many_runs(&Run::plain("aaaa \t"), 32_000, Alignment::Justify);
    assert!(took < std::time::Duration::from_secs(12), "32,000 runs took {took:?}");
}

/// #3655: Pango treats `\n` as an end-of-paragraph, and rebuilding its
/// attributes for every paragraph makes many short forced-break runs
/// quadratic (9.2s for 8,000 runs).
#[cfg(feature = "render")]
#[test]
fn a_paragraph_of_very_many_forced_line_breaks_is_shaped_in_time() {
    use letters_core::model::{Alignment, Run};
    let took = time_of_many_runs(&Run::plain("ab\n"), 8_000, Alignment::Left);
    assert!(
        took < std::time::Duration::from_secs(5),
        "8,000 forced line breaks took {took:?}"
    );
}

/// #3655: the same bound applies before the justified-space measurement pass.
#[cfg(feature = "render")]
#[test]
fn a_justified_paragraph_of_many_forced_line_breaks_is_shaped_in_time() {
    use letters_core::model::{Alignment, Run};
    let took =
        time_of_many_runs_with_shrinking(&Run::plain("a b\n"), 8_000, Alignment::Justify, true);
    assert!(
        took < std::time::Duration::from_secs(5),
        "8,000 justified forced line breaks took {took:?}"
    );
}
