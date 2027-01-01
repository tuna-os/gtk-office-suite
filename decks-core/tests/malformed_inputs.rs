// malformed_inputs.rs — what the ODP reader does with input built to break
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

fn valid_odp() -> Vec<u8> {
    let mut deck = decks_core::engine::Deck::default();
    if let Some(slide) = deck.slides.first_mut() {
        slide.objects.push(decks_core::engine::SlideObject::TextBox {
            x: 40.0,
            y: 40.0,
            w: 300.0,
            h: 80.0,
            text: "A slide with an object on it".into(),
            runs: Vec::new(),
            rotation: 0.0,
            body: Default::default(),
        });
    }
    decks_core::odp::write_bytes(&deck).expect("write an odp")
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
        let _ = decks_core::odp::read(&path);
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
            "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" \
             xmlns:draw=\"d\"><office:body><office:presentation><draw:page>",
        );
        xml.push_str(&"<draw:frame>".repeat(depth));
        xml.push_str("<draw:text-box><text:p>x</text:p></draw:text-box>");
        xml.push_str(&"</draw:frame>".repeat(depth));
        xml.push_str("</draw:page></office:presentation></office:body></office:document-content>");
        cases.push((format!("nested-frames-{depth}"), xml));
    }

    // A deck claiming thousands of slides, and one claiming none.
    let pages = "<draw:page draw:name=\"p\"/>".repeat(5_000);
    cases.push((
        "five-thousand-empty-pages".into(),
        format!(
            "<office:document-content xmlns:office=\"o\" xmlns:draw=\"d\">\
             <office:body><office:presentation>{pages}</office:presentation>\
             </office:body></office:document-content>"
        ),
    ));
    cases.push((
        "presentation-with-no-pages".into(),
        "<office:document-content xmlns:office=\"o\"><office:body>\
         <office:presentation/></office:body></office:document-content>"
            .into(),
    ));

    cases.push((
        "truncated-mid-element".into(),
        "<office:document-content><office:body><office:presentation><draw:page".into(),
    ));
    cases.push((
        "truncated-mid-attribute".into(),
        "<office:document-content><office:body><office:presentation>\
         <draw:frame svg:x=\""
            .into(),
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
         <office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:draw=\"d\">\
         <office:body><office:presentation><draw:page><draw:frame><draw:text-box>\
         <text:p>&d;</text:p></draw:text-box></draw:frame></draw:page>\
         </office:presentation></office:body></office:document-content>"
            .into(),
    ));

    // Geometry a renderer would later multiply, clamp or allocate from.
    // Non-finite and negative sizes are the values that turn a drawing
    // command into a hang or a panic further down.
    for value in ["999999999999999999999cm", "-5cm", "NaNcm", "1e400cm", "0cm", "cm", "5", ""] {
        cases.push((
            format!("frame-geometry-{}", if value.is_empty() { "empty" } else { value }),
            format!(
                "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" \
                 xmlns:draw=\"d\" xmlns:svg=\"sv\"><office:body><office:presentation>\
                 <draw:page><draw:frame svg:x=\"{value}\" svg:y=\"{value}\" \
                 svg:width=\"{value}\" svg:height=\"{value}\"><draw:text-box>\
                 <text:p>x</text:p></draw:text-box></draw:frame></draw:page>\
                 </office:presentation></office:body></office:document-content>"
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

    // Thousands of objects on one page: the shape of a generated deck, and
    // the case where a per-object allocation adds up.
    let frames = "<draw:frame svg:x=\"1cm\" svg:y=\"1cm\" svg:width=\"1cm\" \
                  svg:height=\"1cm\"><draw:text-box><text:p>o</text:p>\
                  </draw:text-box></draw:frame>"
        .repeat(2_000);
    cases.push((
        "two-thousand-objects-on-one-page".into(),
        format!(
            "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" \
             xmlns:draw=\"d\" xmlns:svg=\"sv\"><office:body><office:presentation>\
             <draw:page>{frames}</draw:page></office:presentation></office:body>\
             </office:document-content>"
        ),
    ));

    cases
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
    assert!(panicked.is_empty(), "the reader panicked on: {panicked:?}");
}

/// Fixed seeds run on every pull request. A seed that finds something is
/// added here, which is how a find becomes permanent.
const FIXED_SEEDS: u64 = 2_000;

/// A content.xml exercising the constructs the reader actually branches on,
/// so mutating it reaches styles, headings, lists, tables and spans rather
/// than only plain paragraphs.
const VALID_CONTENT_XML: &str = "<office:document-content xmlns:office=\"o\" \
    xmlns:text=\"t\" xmlns:draw=\"d\" xmlns:style=\"s\" xmlns:fo=\"f\" xmlns:svg=\"sv\">\
    <office:automatic-styles>\
    <style:style style:name=\"T1\" style:family=\"text\">\
    <style:text-properties fo:font-weight=\"bold\" style:text-underline-style=\"solid\"/>\
    </style:style></office:automatic-styles>\
    <office:body><office:presentation>\
    <draw:page draw:name=\"page1\" draw:style-name=\"dp1\">\
    <draw:frame svg:x=\"1cm\" svg:y=\"2cm\" svg:width=\"10cm\" svg:height=\"3cm\">\
    <draw:text-box><text:p>A title <text:span text:style-name=\"T1\">styled</text:span></text:p>\
    </draw:text-box></draw:frame>\
    <draw:custom-shape svg:x=\"2cm\" svg:y=\"6cm\" svg:width=\"4cm\" svg:height=\"4cm\"/>\
    </draw:page>\
    <draw:page draw:name=\"page2\"><draw:frame svg:x=\"1cm\" svg:y=\"1cm\" \
    svg:width=\"5cm\" svg:height=\"2cm\"><draw:text-box><text:p>second</text:p>\
    </draw:text-box></draw:frame></draw:page>\
    </office:presentation></office:body></office:document-content>";

/// Mutations of the packaged bytes. Most are rejected by the zip layer,
/// which is itself worth covering: that rejection path is where a panic on
/// a malformed header would live.
#[test]
fn mutated_packages_are_errors_not_crashes() {
    let base = valid_odp();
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

/// The loss scan over mutated packages: it must never panic, it must still
/// name unsupported content when the part decodes, and a part it cannot
/// decode is a hard error that confirmation cannot override (DCK-001: an
/// incomplete analysis never authorizes a save).
#[test]
fn loss_scan_of_mutated_packages_never_panics_and_never_authorizes_on_failure() {
    const LOSSY_XML: &str = "<office:document-content><draw:page>\
        <office:annotation/><draw:plugin xlink:href=\"v.mp4\"/>\
        <anim:par presentation:preset-class=\"motion-path\"/></draw:page></office:document-content>";
    let dir = tempfile::tempdir().unwrap();
    let base = package(LOSSY_XML);
    let unmutated = dir.path().join("lossy.odp");
    std::fs::write(&unmutated, &base).unwrap();
    let ids = |path: &std::path::Path| {
        let report = decks_core::loss::content_a_save_drops(path.to_str().unwrap());
        let mut v: Vec<String> = report.features.iter().map(|f| f.id.clone()).collect();
        v.sort();
        (v, report.has_hard_errors(), report.validate_save(true).is_ok())
    };
    let (v, hard, confirmed) = ids(&unmutated);
    assert_eq!(v, ["animations", "comments", "media"]);
    assert!(!hard && confirmed);
    for seed in 1..=FIXED_SEEDS {
        let path = dir.path().join(format!("mutated-{seed}.odp"));
        std::fs::write(&path, mutate(seed, &base)).unwrap();
        let result = catch_unwind(AssertUnwindSafe(|| ids(&path)));
        let (v, hard, confirmed) = match result {
            Ok(found) => found,
            Err(_) => panic!("the loss scan panicked on seed {seed}"),
        };
        if hard {
            assert!(!confirmed, "seed {seed}: a failed inspection authorized a confirmed save");
        }
        let _ = v;
    }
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
    let base = valid_odp();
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
// cases above stop at 10,000 levels. Here the readers run in a child
// process — this test binary again, with `DEEP_NESTING_CHILD` set — on
// 100,000 levels, and the parent fails when the child dies (an overflow) or
// overruns its budget (super-linear work) (#1206). `DEEP_NESTING_DEPTH`
// raises the depth.

const DEEP_NESTING_CHILD: &str = "DEEP_NESTING_CHILD";

fn depth() -> usize {
    std::env::var("DEEP_NESTING_DEPTH").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000)
}

fn nested(open: &str, close: &str, inner: &str, depth: usize) -> String {
    let mut xml = String::from(
        "<office:document-content xmlns:office=\"o\" xmlns:draw=\"d\" xmlns:text=\"t\">\
         <office:body><office:presentation><draw:page draw:name=\"1\">",
    );
    xml.push_str(&open.repeat(depth));
    xml.push_str(inner);
    xml.push_str(&close.repeat(depth));
    xml.push_str("</draw:page></office:presentation></office:body></office:document-content>");
    xml
}

/// A pptx Decks wrote, its first slide replaced by `slide`.
fn pptx_with_slide(slide: &str) -> Vec<u8> {
    pptx_with_chart(slide, None)
}

/// A slide of one graphic frame that holds `graphic`.
fn frame_slide(graphic: &str) -> String {
    format!(
        "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
         xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><p:cSld><p:spTree>\
         <p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"4\" name=\"f\"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>\
         <p:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"3000000\" cy=\"2000000\"/></p:xfrm>\
         <a:graphic><a:graphicData>{graphic}</a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>"
    )
}

/// The same, and the slide's relationship `rIdChart` is the chart part
/// `chart` when there is one: `<c:chart r:id="rIdChart"/>` in a graphic
/// frame of `slide` shows it.
fn pptx_with_chart(slide: &str, chart: Option<&str>) -> Vec<u8> {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deep.pptx");
    decks_core::write_deck(path.to_str().unwrap(), &decks_core::Deck::new()).unwrap();
    let mut source = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut buffer = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
        for i in 0..source.len() {
            let mut entry = source.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name == "ppt/slides/slide1.xml" {
                bytes = slide.as_bytes().to_vec();
            }
            if name == "ppt/slides/_rels/slide1.xml.rels" && chart.is_some() {
                let rel = "<Relationship Id=\"rIdChart\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart\" Target=\"../charts/chart1.xml\"/></Relationships>";
                bytes = String::from_utf8(bytes).unwrap().replace("</Relationships>", rel).into_bytes();
            }
            writer.start_file(name, SimpleFileOptions::default()).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        if let Some(chart) = chart {
            writer.start_file("ppt/charts/chart1.xml", SimpleFileOptions::default()).unwrap();
            writer.write_all(chart.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }
    buffer
}

/// Runs only as the child `deep_nesting_neither_overflows_nor_crawls` starts.
#[test]
#[ignore = "the child process of deep_nesting_neither_overflows_nor_crawls"]
fn deep_nesting_child() {
    if std::env::var_os(DEEP_NESTING_CHILD).is_none() {
        return;
    }
    let depth = depth();
    for (name, xml) in [
        ("spans", nested("<draw:frame><draw:text-box><text:p>", "</text:p></draw:text-box></draw:frame>", "", 1)
            .replace("<text:p></text:p>", &format!("<text:p>{}x{}</text:p>", "<text:span>".repeat(depth), "</text:span>".repeat(depth)))),
        ("frames", nested("<draw:frame>", "</draw:frame>", "", depth)),
        ("groups", nested("<draw:g>", "</draw:g>", "<draw:rect/>", depth)),
        ("lists", nested("<draw:frame><draw:text-box>", "</draw:text-box></draw:frame>", "", 1)
            .replace("<draw:text-box></draw:text-box>", &format!("<draw:text-box>{}<text:p>x</text:p>{}</draw:text-box>",
                "<text:list><text:list-item>".repeat(depth), "</text:list-item></text:list>".repeat(depth)))),
    ] {
        eprintln!("reading odp {name}");
        let _ = read_without_unwinding(&package(&xml));
    }
    let group = "<p:grpSp><p:nvGrpSpPr><p:cNvPr id=\"9\" name=\"g\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>";
    let slide = format!(
        "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree>{}{}</p:spTree></p:cSld></p:sld>",
        group.repeat(depth),
        "</p:grpSp>".repeat(depth)
    );
    // #2605: what a graphic frame holds is as deep as its author made it,
    // and a chart part of theme colours with no end tags had each one
    // searched for to the end of the part.
    let colours = format!("<c:chartSpace xmlns:c=\"c\" xmlns:a=\"a\">{}</c:chartSpace>", "<a:schemeClr val=\"accent1\">".repeat(depth));
    for (name, bytes) in [
        ("groups", pptx_with_slide(&slide)),
        ("graphic frame", pptx_with_slide(&frame_slide(&format!("{}{}", "<a:x>".repeat(depth), "</a:x>".repeat(depth))))),
        ("chart of theme colours", pptx_with_chart(&frame_slide("<c:chart r:id=\"rIdChart\"/>"), Some(&colours))),
    ] {
        eprintln!("reading pptx {name}");
        let mut file = tempfile::Builder::new().suffix(".pptx").tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        file.flush().unwrap();
        let path = file.path().to_str().unwrap().to_string();
        let _ = catch_unwind(AssertUnwindSafe(|| decks_core::read_deck(&path)));
    }
    eprintln!("deep nesting: all read");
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

/// #2398: hostile `.pptx` values that stopped Decks on open or first draw.
#[test]
fn hostile_pptx_values_do_not_panic_or_blow_up() {
    let sp = |sppr: &str, body: &str| {
        format!(
            "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
             xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree>\
             <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"s\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>\
             <p:spPr>{sppr}</p:spPr>{body}</p:sp></p:spTree></p:cSld></p:sld>"
        )
    };
    let cases = [
        // item 1: a colour with half a multi-byte character
        sp("<a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"10\" cy=\"10\"/></a:xfrm><a:solidFill><a:srgbClr val=\"0é000\"/></a:solidFill>", ""),
        // item 2: a huge list start
        sp("", "<p:txBody><a:bodyPr/><a:p><a:pPr><a:buAutoNum type=\"alphaUcPeriod\" startAt=\"4294967295\"/></a:pPr><a:r><a:t>x</a:t></a:r></a:p></p:txBody>"),
        // item 5: a non-finite offset on a rotated shape, and a shadow distance
        sp("<a:xfrm rot=\"60000\"><a:off x=\"inf\" y=\"0\"/><a:ext cx=\"10\" cy=\"10\"/></a:xfrm><a:effectLst><a:outerShdw dist=\"1e999\" dir=\"0\"><a:srgbClr val=\"000000\"/></a:outerShdw></a:effectLst>", ""),
    ];
    for slide in cases {
        let bytes = pptx_with_slide(&slide);
        let mut file = tempfile::Builder::new().suffix(".pptx").tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        file.flush().unwrap();
        let path = file.path().to_str().unwrap().to_string();
        let read = catch_unwind(AssertUnwindSafe(|| decks_core::read_deck(&path)));
        let read = read.expect("read_deck panicked on a hostile value");
        // Items 2 and 3 do their harm after the read: lay the deck out.
        if let Ok(deck) = read {
            let out = tempfile::Builder::new().suffix(".pptx").tempfile().unwrap();
            let _ = catch_unwind(AssertUnwindSafe(|| decks_core::write_deck(out.path().to_str().unwrap(), &deck)))
                .expect("write_deck panicked");
        }
    }
}

#[test]
fn a_wide_table_grid_is_bounded() {
    let mut t = decks_core::engine::table::TableData { rows: vec![vec![Default::default()]; 2_000_000], ..Default::default() };
    t.rows[0] = vec![Default::default(); 4];
    assert!(t.owners().len() * 4 <= 1_000_000);
}

fn read_pptx_bytes(bytes: &[u8]) -> decks_core::Deck {
    let mut file = tempfile::Builder::new().suffix(".pptx").tempfile().unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    decks_core::read_deck(file.path().to_str().unwrap()).expect("the deck reads")
}

/// #2605: the canvas draws a cell's own edge at its column's position, so
/// a row the file gives more cells than its grid has columns must not
/// reach it. The suite cannot draw; it holds the model to what the draw
/// assumes.
#[test]
fn a_table_row_is_no_longer_than_its_grid() {
    let cell = |pr: &str| format!("<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>x</a:t></a:r></a:p></a:txBody><a:tcPr>{pr}</a:tcPr></a:tc>");
    let edge = "<a:lnL w=\"12700\"><a:solidFill><a:srgbClr val=\"000000\"/></a:solidFill></a:lnL>";
    for grid in ["", "<a:tblGrid><a:gridCol w=\"1000000\"/></a:tblGrid>"] {
        let table = format!("<a:tbl><a:tblPr/>{grid}<a:tr h=\"370840\">{}{}{}</a:tr></a:tbl>", cell(""), cell(edge), cell(edge));
        let deck = read_pptx_bytes(&pptx_with_slide(&frame_slide(&table)));
        let tables: Vec<_> = deck.slides.iter().flat_map(|s| &s.objects).filter_map(|o| match o {
            decks_core::SlideObject::Table { table, .. } => Some(table),
            _ => None,
        }).collect();
        assert_eq!(tables.len(), 1, "the table is read");
        for row in &tables[0].rows {
            assert!(row.len() <= tables[0].col_widths.len(), "a row of {} cells in a grid of {}", row.len(), tables[0].col_widths.len());
        }
    }
}

/// #2605: cairo-rs makes a C string of chart text and panics on a NUL
/// byte in it, on the first draw. No text read from a file has one.
#[test]
fn no_text_from_a_file_has_a_nul_byte() {
    let chart = "<c:chartSpace xmlns:c=\"c\" xmlns:a=\"a\"><c:chart><c:title><c:tx><c:rich><a:p><a:r><a:t>T\0itle</a:t></a:r></a:p></c:rich></c:tx></c:title>\
                 <c:plotArea><c:barChart><c:ser><c:tx><c:strRef><c:strCache><c:pt idx=\"0\"><c:v>S\0</c:v></c:pt></c:strCache></c:strRef></c:tx>\
                 <c:cat><c:strRef><c:strCache><c:pt idx=\"0\"><c:v>\0A</c:v></c:pt></c:strCache></c:strRef></c:cat>\
                 <c:val><c:numRef><c:numCache><c:pt idx=\"0\"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>";
    let framed = frame_slide("<c:chart r:id=\"rIdChart\"/>");
    let run = framed.replace("<p:graphicFrame>", "<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"s\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>A\0B</a:t></a:r><a:r><a:t>C&#0;D</a:t></a:r><a:r><a:t>E&#x0;F</a:t></a:r></a:p></p:txBody></p:sp><p:graphicFrame>");
    let deck = read_pptx_bytes(&pptx_with_chart(&run, Some(chart)));
    let model = format!("{deck:?}");
    assert!(model.contains("Chart"), "the chart is read: {model}");
    assert!(model.contains("itle"), "its title is read: {model}");
    // `{:?}` writes a NUL byte as a backslash and a zero.
    assert!(!model.contains("\\0"), "a NUL byte reached the model: {model}");
}

/// A slide that states a number of each kind the `.pptx` reader keeps as a
/// float: places, sizes, angles, widths, insets, spacing and path points.
const SLIDE_OF_NUMBERS: &str = "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
    xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><p:cSld><p:spTree>\
    <p:sp><p:nvSpPr><p:cNvPr id=\"7\" name=\"t\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr><p:spPr/>\
    <p:txBody><a:bodyPr/><a:p><a:r><a:t>z</a:t></a:r></a:p></p:txBody></p:sp>\
    <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"s\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>\
    <p:spPr><a:xfrm rot=\"60000\"><a:off x=\"100\" y=\"200\"/><a:ext cx=\"3000000\" cy=\"2000000\"/></a:xfrm>\
    <a:prstGeom prst=\"roundRect\"><a:avLst><a:gd name=\"adj\" fmla=\"val 16667\"/></a:avLst></a:prstGeom>\
    <a:gradFill><a:gsLst><a:gs pos=\"0\"><a:srgbClr val=\"FF0000\"><a:alpha val=\"50000\"/></a:srgbClr></a:gs>\
    <a:gs pos=\"100000\"><a:srgbClr val=\"0000FF\"/></a:gs></a:gsLst><a:lin ang=\"5400000\"/></a:gradFill>\
    <a:ln w=\"12700\"><a:solidFill><a:srgbClr val=\"000000\"/></a:solidFill></a:ln>\
    <a:effectLst><a:glow rad=\"63500\"><a:srgbClr val=\"00FF00\"><a:alpha val=\"40000\"/></a:srgbClr></a:glow>\
    <a:outerShdw blurRad=\"50800\" dist=\"38100\" dir=\"2700000\"><a:srgbClr val=\"000000\"><a:alpha val=\"43000\"/></a:srgbClr></a:outerShdw></a:effectLst></p:spPr>\
    <p:txBody><a:bodyPr lIns=\"91440\" tIns=\"45720\" rIns=\"91440\" bIns=\"45720\" numCol=\"2\" spcCol=\"91440\"><a:normAutofit fontScale=\"90000\" lnSpcReduction=\"10000\"/></a:bodyPr>\
    <a:p><a:pPr marL=\"342900\" indent=\"-342900\" lvl=\"1\"><a:lnSpc><a:spcPct val=\"90000\"/></a:lnSpc><a:spcBef><a:spcPts val=\"1000\"/></a:spcBef>\
    <a:spcAft><a:spcPct val=\"20000\"/></a:spcAft><a:buSzPct val=\"80000\"/><a:buAutoNum type=\"romanUcPeriod\" startAt=\"3\"/></a:pPr>\
    <a:r><a:rPr sz=\"1800\" baseline=\"30000\"/><a:t>x</a:t></a:r></a:p>\
    <a:p><a:pPr><a:lnSpc><a:spcPts val=\"2400\"/></a:lnSpc><a:buSzPts val=\"1200\"/><a:buChar char=\"-\"/></a:pPr><a:r><a:t>y</a:t></a:r></a:p>\
    <a:p><a:pPr><a:buSzPct val=\"70000\"/><a:buChar char=\"*\"/></a:pPr><a:r><a:t>w</a:t></a:r></a:p></p:txBody></p:sp>\
    <p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"c\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>\
    <p:spPr><a:xfrm><a:off x=\"500\" y=\"600\"/><a:ext cx=\"1000000\" cy=\"1000000\"/></a:xfrm>\
    <a:custGeom><a:pathLst><a:path w=\"1000\" h=\"1000\"><a:moveTo><a:pt x=\"0\" y=\"0\"/></a:moveTo><a:lnTo><a:pt x=\"1000\" y=\"0\"/></a:lnTo>\
    <a:arcTo wR=\"500\" hR=\"500\" stAng=\"0\" swAng=\"5400000\"/><a:cubicBezTo><a:pt x=\"1\" y=\"2\"/><a:pt x=\"3\" y=\"4\"/><a:pt x=\"5\" y=\"6\"/></a:cubicBezTo>\
    <a:close/></a:path></a:pathLst></a:custGeom><a:solidFill><a:srgbClr val=\"112233\"/></a:solidFill></p:spPr></p:sp>\
    <p:cxnSp><p:nvCxnSpPr><p:cNvPr id=\"5\" name=\"l\"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr><a:xfrm><a:off x=\"10\" y=\"20\"/><a:ext cx=\"1000\" cy=\"2000\"/></a:xfrm>\
    <a:prstGeom prst=\"line\"><a:avLst/></a:prstGeom><a:ln w=\"25400\"><a:solidFill><a:srgbClr val=\"000000\"/></a:solidFill></a:ln></p:spPr></p:cxnSp>\
    <p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"4\" name=\"f\"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>\
    <p:xfrm><a:off x=\"700\" y=\"800\"/><a:ext cx=\"3000000\" cy=\"2000000\"/></p:xfrm>\
    <a:graphic><a:graphicData><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w=\"1000000\"/><a:gridCol w=\"1000000\"/></a:tblGrid><a:tr h=\"370840\">\
    <a:tc><a:txBody><a:bodyPr/><a:p><a:pPr marL=\"100\" indent=\"10\"/><a:r><a:t>x</a:t></a:r></a:p></a:txBody>\
    <a:tcPr marL=\"91440\" marT=\"45720\" marR=\"91440\" marB=\"45720\"><a:lnL w=\"12700\"><a:solidFill><a:srgbClr val=\"000000\"/></a:solidFill></a:lnL></a:tcPr></a:tc>\
    <a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>y</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>\
    <p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"6\" name=\"g\"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>\
    <p:xfrm><a:off x=\"900\" y=\"1000\"/><a:ext cx=\"3000000\" cy=\"2000000\"/></p:xfrm>\
    <a:graphic><a:graphicData><c:chart r:id=\"rIdChart\"/></a:graphicData></a:graphic></p:graphicFrame>\
    </p:spTree></p:cSld></p:sld>";

/// The chart of that slide's chart frame.
const CHART_OF_NUMBERS: &str = "<c:chartSpace xmlns:c=\"c\"><c:chart><c:plotArea><c:barChart><c:ser>\
    <c:cat><c:strRef><c:strCache><c:pt idx=\"0\"><c:v>A</c:v></c:pt></c:strCache></c:strRef></c:cat>\
    <c:val><c:numRef><c:numCache><c:pt idx=\"0\"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>";

/// The layout of that slide: the place and the text style its title takes.
const LAYOUT_OF_NUMBERS: &str = "<p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree>\
    <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"t\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr>\
    <p:spPr><a:xfrm><a:off x=\"1100\" y=\"1200\"/><a:ext cx=\"3000000\" cy=\"1000000\"/></a:xfrm></p:spPr>\
    <p:txBody><a:bodyPr lIns=\"91440\" tIns=\"45720\"/><a:lstStyle><a:lvl1pPr marL=\"342900\" indent=\"-342900\">\
    <a:lnSpc><a:spcPct val=\"90000\"/></a:lnSpc><a:buSzPct val=\"80000\"/><a:buChar char=\"-\"/></a:lvl1pPr></a:lstStyle>\
    <a:p><a:endParaRPr/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sldLayout>";

/// Where the numbers are in the attribute values of `xml`: each run of
/// digits, with its sign and decimal point. Namespaces are left alone.
fn numbers_in_attributes(xml: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = xml.as_bytes();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(open) = xml[from..].find("=\"").map(|p| from + p + 2) {
        let close = open + xml[open..].find('"').unwrap_or(0);
        let name = xml[..open - 2].rsplit(char::is_whitespace).next().unwrap_or("");
        let mut at = open;
        while at < close && !name.starts_with("xmlns") {
            if !bytes[at].is_ascii_digit() {
                at += 1;
                continue;
            }
            let start = if at > open && bytes[at - 1] == b'-' { at - 1 } else { at };
            while at < close && (bytes[at].is_ascii_digit() || bytes[at] == b'.') {
                at += 1;
            }
            found.push(start..at);
        }
        from = close + 1;
    }
    found
}

/// The first float in a model's `{:?}` that is not finite, or is past
/// 1e15, which no unit of a slide reaches. Quoted text is not read.
fn float_out_of_range(model: &str) -> Option<String> {
    let mut quoted = false;
    let mut escaped = false;
    let mut word = String::new();
    for c in model.chars().chain(std::iter::once(' ')) {
        if quoted {
            quoted = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+') {
            word.push(c);
            continue;
        }
        quoted = c == '"';
        // `{:?}` writes a float with a point, an exponent, or as `inf` or `NaN`.
        let float = word.contains(['.', 'e']) || matches!(word.trim_start_matches('-'), "inf" | "NaN");
        if let (true, Ok(n)) = (float, word.parse::<f64>()) {
            if n.is_nan() || n.abs() > 1e15 {
                return Some(word);
            }
        }
        word.clear();
    }
    None
}

/// `package` with `xml` as its part `name`, in place of the one it has.
fn with_part(package: &[u8], name: &str, xml: &str) -> Vec<u8> {
    use std::io::Read;
    let mut source = zip::ZipArchive::new(Cursor::new(package)).unwrap();
    let mut buffer = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
        for i in 0..source.len() {
            let mut entry = source.by_index(i).unwrap();
            let entry_name = entry.name().unwrap().into_owned();
            if entry_name == name {
                continue;
            }
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            writer.start_file(entry_name, SimpleFileOptions::default()).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.start_file(name, SimpleFileOptions::default()).unwrap();
        writer.write_all(xml.as_bytes()).unwrap();
        writer.finish().unwrap();
    }
    buffer
}

/// A number a file states is kept only when the model can hold it. Cairo
/// refuses a transform by `inf` or `NaN`; every later call on that context
/// is an error, and the canvas unwraps those. The suite cannot draw, so it
/// holds the model to what the draw assumes: each number of a slide, in
/// `.pptx`, of its layout, and of the `.odp` Decks writes of it, is replaced in turn by one
/// that is not finite or is far past any unit, and no float of the model
/// read back may be such a number.
#[test]
fn no_number_from_a_file_is_one_the_model_cannot_hold() {
    use std::io::Read;
    let read = |bytes: &[u8], suffix: &str| {
        let mut file = tempfile::Builder::new().suffix(suffix).tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file.flush().unwrap();
        decks_core::read_deck(file.path().to_str().unwrap())
    };
    let layout = "ppt/slideLayouts/slideLayout1.xml";
    let pptx = with_part(&pptx_with_chart(SLIDE_OF_NUMBERS, Some(CHART_OF_NUMBERS)), layout, LAYOUT_OF_NUMBERS);
    let deck = read(&pptx, ".pptx").expect("the slide reads");
    assert_eq!(deck.slides[0].objects.len(), 6, "its title, two shapes, line, table and chart are read");
    assert_eq!(float_out_of_range(&format!("{deck:?}")), None, "the slide as written");
    let odp = decks_core::odp::write_bytes(&deck).expect("write an odp");
    let part = |name: &str| {
        let mut xml = String::new();
        zip::ZipArchive::new(Cursor::new(&odp)).unwrap().by_name(name).unwrap().read_to_string(&mut xml).unwrap();
        xml
    };
    let parts = [
        (&pptx, ".pptx", "ppt/slides/slide1.xml", SLIDE_OF_NUMBERS.to_string()),
        (&pptx, ".pptx", layout, LAYOUT_OF_NUMBERS.to_string()),
        (&odp, ".odp", "content.xml", part("content.xml")),
        (&odp, ".odp", "styles.xml", part("styles.xml")),
    ];
    // Too many digits for a float is `inf` too, and has no letter in it:
    // an ODF length is read up to its unit.
    let hostile = ["inf".to_string(), "NaN".to_string(), "1e300".to_string(), "9".repeat(400)];
    let (mut kept, mut stated) = (Vec::new(), 0);
    for (package, suffix, name, xml) in &parts {
        let numbers = numbers_in_attributes(xml);
        assert!(!numbers.is_empty(), "{name} states no number");
        stated += numbers.len();
        for number in &numbers {
            for bad in &hostile {
                let changed = format!("{}{bad}{}", &xml[..number.start], &xml[number.end..]);
                // A reader that refuses the file is a correct reader.
                let Ok(deck) = read(&with_part(package, name, &changed), suffix) else { continue };
                if let Some(float) = float_out_of_range(&format!("{deck:?}")) {
                    let attribute = xml[..number.start].rfind(char::is_whitespace).map_or(0, |at| at + 1);
                    kept.push(format!("{name}: {}{bad:.8} is {float} in the model", &xml[attribute..number.start]));
                }
            }
        }
    }
    assert!(stated >= 150, "the four parts state {stated} numbers");
    // A chart's own labels are placed by the text of an element.
    let rels = "<Relationships><Relationship Id=\"rId1\" Target=\"../drawings/drawing1.xml\" \
                Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartUserShapes\"/></Relationships>";
    let labelled = with_part(&pptx, "ppt/charts/_rels/chart1.xml.rels", rels);
    for share in ["0.25".to_string()].iter().chain(&hostile) {
        let drawing = format!(
            "<c:userShapes xmlns:c=\"c\" xmlns:a=\"a\" xmlns:cdr=\"cdr\"><cdr:relSizeAnchor><cdr:from><cdr:x>{share}</cdr:x><cdr:y>0.1</cdr:y></cdr:from>\
             <cdr:to><cdr:x>0.5</cdr:x><cdr:y>0.5</cdr:y></cdr:to><cdr:sp><cdr:nvSpPr><cdr:cNvPr id=\"2\" name=\"u\"/><cdr:cNvSpPr/></cdr:nvSpPr><cdr:spPr/>\
             <cdr:txBody><a:bodyPr/><a:p><a:r><a:t>u</a:t></a:r></a:p></cdr:txBody></cdr:sp></cdr:relSizeAnchor></c:userShapes>"
        );
        let Ok(deck) = read(&with_part(&labelled, "ppt/drawings/drawing1.xml", &drawing), ".pptx") else { continue };
        assert!(share != "0.25" || deck.slides[0].objects.len() == 7, "the chart's label is read");
        if let Some(float) = float_out_of_range(&format!("{deck:?}")) {
            kept.push(format!("chart label: cdr:x {share:.8} is {float} in the model"));
        }
    }
    assert!(kept.is_empty(), "{} numbers the model cannot hold:\n{}", kept.len(), kept.join("\n"));
}

/// #2999: the hostile-layout case. Reading a file is not laying it out:
/// Pango places a tab by stepping from stop to stop from the layout's edge,
/// through the indent, and past the last stop it repeats the last gap. Both
/// numbers are the file's to state, so the case reads a file that states
/// them badly, builds what the renderer asks Pango for, and counts the stops
/// a line can cross. It times nothing.
#[test]
fn a_hostile_indent_and_tab_size_do_not_multiply_the_stops_a_line_crosses() {
    // The renderer's Pango units: 1024 to a pixel, 2^31 of them.
    let units = |px: f64| f64::from((px * 1024.0) as i32);
    let file = Default::default();
    // A plain first line, a hanging one, and a marker with no room to hang
    // in, which pushes the first line on.
    for properties in [
        "indent=\"99999999999\" defTabSz=\"10\"><a:buNone/>",
        "marL=\"99999999999\" indent=\"-99999999999\" defTabSz=\"10\"><a:buNone/>",
        "indent=\"99999999999\" defTabSz=\"10\"><a:buChar char=\"-\"/>",
    ] {
        let slide = format!(
            "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
             xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree>\
             <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"s\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/>\
             <p:txBody><a:bodyPr/><a:p><a:pPr {properties}</a:pPr><a:r><a:t>\tx</a:t></a:r></a:p></p:txBody></p:sp>\
             </p:spTree></p:cSld></p:sld>"
        );
        let deck = read_pptx_bytes(&pptx_with_slide(&slide));
        let st = deck
            .slides
            .iter()
            .flat_map(|s| &s.objects)
            .find_map(|o| match o {
                decks_core::SlideObject::TextBox { body, .. } => body.paras.first().cloned(),
                _ => None,
            })
            .expect("a paragraph");
        assert!(st.indent.abs() > 1.0e7, "the file states what the case is about: {}", st.indent);

        let marked = properties.contains("buChar");
        let g = st.geometry(600.0, 1.0, marked);
        // The marker's own width is the font's; any width will do.
        let indent = g.marker_x.map_or(g.first_indent, |x| g.first_indent + (x + 20.0 - g.text_x).max(0.0));
        let stops = st.layout_tab_stops(file, 1.0, &g, indent);
        let reach = (units(g.text_width) + units(indent).abs()).min(f64::from(i32::MAX));
        let (last, gap) = match stops.as_slice() {
            [] => panic!("no stops"),
            [only] => (units(only.pos), units(only.pos)),
            [.., a, b] => (units(b.pos), units(b.pos) - units(a.pos)),
        };
        let crossed = stops.len() as f64 + ((reach - last) / gap).max(0.0);
        assert!(crossed <= 4100.0, "{properties}: a line can cross {crossed} stops");
    }
}

/// #2999: Pango's layout slows with the square of the styled runs it holds,
/// and the file states how many runs a paragraph has. The case reads one
/// paragraph of far more than a layout is given and holds the runs the
/// renderer lays out to the bound, with all the text kept.
#[test]
fn a_paragraph_of_very_many_runs_is_laid_out_in_a_bounded_count_of_them() {
    const RUNS: usize = 20_000;
    let runs: String = (0..RUNS)
        .map(|i| format!("<a:r><a:rPr sz=\"{}\"/><a:t>x</a:t></a:r>", 1000 + (i % 2) * 100))
        .collect();
    let slide = format!(
        "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree>\
         <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"s\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/>\
         <p:txBody><a:bodyPr/><a:p>{runs}</a:p></p:txBody></p:sp>\
         </p:spTree></p:cSld></p:sld>"
    );
    let deck = read_pptx_bytes(&pptx_with_slide(&slide));
    let runs = deck
        .slides
        .iter()
        .flat_map(|s| &s.objects)
        .find_map(|o| match o {
            decks_core::SlideObject::TextBox { runs, .. } => Some(runs),
            _ => None,
        })
        .expect("a text box");
    let mut paragraphs = decks_core::engine::text_body::paragraphs(runs);
    assert_eq!(paragraphs.len(), 1);
    let paragraph = paragraphs.remove(0);
    let bound = decks_core::engine::text_body::MAX_STYLED_RUNS;
    assert!(paragraph.len() > bound, "the file states what the case is about: {} runs", paragraph.len());
    let laid_out = decks_core::engine::text_body::bounded_runs(paragraph);
    assert_eq!(laid_out.len(), bound);
    assert_eq!(laid_out.iter().map(|r| r.text.len()).sum::<usize>(), RUNS, "no text is lost");
}
