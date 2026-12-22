//! Performance budgets for Letters' document paths (#1208).
//!
//! performance-accessibility.md asks for representative small, medium and
//! large documents, p50/p95 latency with explicit budgets, and the sample
//! count and runtime recorded. Each measurement here prints its samples and
//! p50, and fails when its second slowest sample exceeds its budget (one
//! stalled sample is the host's, #3276). These are ordinary
//! integration tests in the PR lane, like tables-core's, so a change that
//! makes saving or typing in a long document slower can't merge unnoticed.
//!
//! Budgets are set well above what a CI runner takes, so they catch
//! accidental quadratic work, not noise. Measured on the development
//! container (debug build, 7 samples, the three tests in parallel) when
//! they were set, p50: large (5,000 paragraphs) DOCX save 3.8 s and open
//! 4.5 s, ODT save 0.3 s and open 0.3 s; 200 characters typed into it 0.9 s.
//!
//! Writing this found the DOCX save quadratic in list items: rdocx's
//! add_*_list_item clones the whole document on every call, so the large
//! document took 30 s to save. docx::write now allocates each list
//! definition once (#1208); the 15 s budget fails the old behaviour.

use std::hint::black_box;
use std::time::{Duration, Instant};

use letters_core::edit::{self, apply_all};
use letters_core::Document;
use suite_common_core::perf_budget::{gated_sample, scaled};

mod support;
use support::{document, Size, LARGE, MEDIUM, SMALL};

const SAMPLES: usize = 7;

fn measure<F: FnMut()>(name: &str, budget: Duration, mut operation: F) {
    let budget = scaled(budget);
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        operation();
        samples.push(start.elapsed());
    }
    check(name, budget, samples);
}

/// Fails when the gated sample (`gated_sample`: the second slowest) is over
/// `budget`, so one stalled sample does not fail the lane but code that is
/// slow every time does (#3276).
fn check(name: &str, budget: Duration, mut samples: Vec<Duration>) {
    let gate = gated_sample(&mut samples);
    let p50 = samples[samples.len() / 2];
    eprintln!("{name}: p50={p50:?} gate={gate:?} budget={budget:?} samples={samples:?}");
    assert!(gate <= budget, "{name}: second slowest sample {gate:?} is over its {budget:?} budget; samples={samples:?}");
}

#[test]
fn one_stalled_sample_passes_the_budget() {
    let mut samples = vec![Duration::from_millis(40); SAMPLES];
    samples[SAMPLES - 1] = Duration::from_secs(21);
    check("stalled", Duration::from_secs(1), samples);
}

#[test]
#[should_panic(expected = "over its")]
fn code_slow_every_time_fails_the_budget() {
    check("slow", Duration::from_secs(1), vec![Duration::from_millis(1_200); SAMPLES]);
}

fn budget(size: &Size, small_ms: u64, large_ms: u64) -> Duration {
    // Linear between the small and large budgets, by paragraph count.
    let t = (size.paragraphs as f64 - SMALL.paragraphs as f64) / (LARGE.paragraphs - SMALL.paragraphs) as f64;
    Duration::from_millis(small_ms + ((large_ms - small_ms) as f64 * t.clamp(0.0, 1.0)) as u64)
}

/// A directory in memory for the files the timed saves write. A save ends in
/// an fsync, so on a CI node's shared disk a busy neighbour would decide the
/// result; the budget is there to catch extra work in our code, not to time
/// the runner's disk. Falls back to an ordinary directory without /dev/shm.
fn in_memory_dir() -> tempfile::TempDir {
    if std::path::Path::new("/dev/shm").is_dir() {
        if let Ok(dir) = tempfile::Builder::new().tempdir_in("/dev/shm") {
            return dir;
        }
    }
    tempfile::tempdir().unwrap()
}

#[test]
fn docx_and_odt_save_and_open_stay_within_budget() {
    let dir = in_memory_dir();
    for size in [&SMALL, &MEDIUM, &LARGE] {
        let doc = document(size);
        type Write = fn(&Document, &std::path::Path) -> Result<(), String>;
        type Read = fn(&str) -> Result<Document, String>;
        let formats: [(&str, Write, Read); 2] = [
            ("docx", |d, p| letters_core::docx::write(d, p), letters_core::docx::read),
            ("odt", |d, p| letters_core::odt::write(d, p), letters_core::odt::read),
        ];
        for (format, write, read) in formats {
            let path = dir.path().join(format!("{}.{format}", size.name));
            measure(&format!("{} {format} save", size.name), budget(size, 1_000, 15_000), || {
                write(&doc, &path).expect("save");
            });
            measure(&format!("{} {format} open", size.name), budget(size, 1_000, 15_000), || {
                let back = read(path.to_str().unwrap()).expect("open");
                assert_eq!(back.paragraphs.len(), doc.paragraphs.len(), "{format} lost paragraphs");
                black_box(back);
            });
            // A container's /dev/shm is 64 MB by default.
            std::fs::remove_file(&path).unwrap();
        }
    }
}

#[test]
fn markdown_round_trip_stays_within_budget() {
    for size in [&SMALL, &MEDIUM, &LARGE] {
        let doc = document(size);
        let text = letters_core::markdown::serialize(&doc);
        measure(&format!("{} markdown serialize", size.name), budget(size, 100, 2_000), || {
            black_box(letters_core::markdown::serialize(&doc));
        });
        measure(&format!("{} markdown parse", size.name), budget(size, 100, 3_000), || {
            black_box(letters_core::markdown::parse(&text));
        });
    }
}

/// Typing is the latency a user feels most. 200 characters typed one at a
/// time near the end of the document, each through the model's edit op.
#[test]
fn typing_into_a_document_stays_within_budget() {
    for size in [&SMALL, &MEDIUM, &LARGE] {
        let base = document(size);
        measure(&format!("{} typing 200 characters", size.name), budget(size, 200, 3_000), || {
            let mut doc = base.clone();
            let start = edit::doc_len(&doc).saturating_sub(10);
            let typed = "the quick brown fox jumps over the lazy dog ".chars().cycle().take(200);
            for (at, c) in (start..).zip(typed) {
                let op = edit::typing(&doc, at, &c.to_string()).expect("typing op");
                apply_all(&mut doc, &[op]).expect("apply");
            }
            black_box(doc);
        });
    }
}

/// Scrolling a 500-page document (#1282): a frame finds the pages in view
/// by binary search and draws only those, so it costs the same at the last
/// page as at the first. The Print Layout view used to re-sum every page
/// above each page it placed, testing every page each frame: quadratic in
/// the pages, and repeated on every pointer motion over them.
#[cfg(feature = "render")]
#[test]
fn a_frame_of_a_500_page_document_draws_only_the_visible_pages() {
    use letters_core::layout::pango::Typeset;
    use letters_core::layout::LayoutOptions;
    let mut paragraphs = LARGE.paragraphs;
    let typeset = loop {
        let t = Typeset::new(document(&Size { name: "long", paragraphs }), LayoutOptions::default());
        if t.tree().pages.len() >= 500 {
            break t;
        }
        paragraphs = paragraphs * 500 / t.tree().pages.len().max(1) + 100;
    };
    let pages = typeset.tree().pages.len();
    let scale = 96.0 / 72.0;
    let stack = typeset.tree().page_stack(scale, 24.0);
    let (w, h) = stack.size(0);
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w.ceil() as i32, h.ceil() as i32).unwrap();
    let view_h = 1_000.0;
    let frame = |top: f64| {
        let visible = stack.visible(top, top + view_h);
        assert!(!visible.is_empty() && visible.len() <= 3, "{} pages in view", visible.len());
        let cr = cairo::Context::new(&surface).unwrap();
        cr.scale(scale, scale);
        for index in visible {
            typeset.draw_page(&cr, index);
        }
    };
    let bottom = stack.height() - view_h;
    for (name, top) in [("first page", 0.0), ("last page", bottom)] {
        measure(&format!("{pages}-page document, frame at the {name}"), Duration::from_millis(250), || frame(top));
    }
    // And finding them costs nothing measurable at either end. The fastest of
    // several samples: one alone is under a millisecond, so a busy node that
    // takes the core away once fails the comparison below (#3216), while a
    // walk over the pages is slow in every sample.
    let find = |top: f64| {
        let sample = || {
            let start = Instant::now();
            for _ in 0..1_000 {
                black_box(stack.visible(top, top + view_h));
                black_box(stack.nearest(top + view_h / 2.0));
            }
            start.elapsed()
        };
        (0..SAMPLES).map(|_| sample()).min().unwrap()
    };
    let (at_top, at_bottom) = (find(0.0), find(bottom));
    eprintln!("1000 lookups: top {at_top:?}, bottom {at_bottom:?}");
    assert!(at_bottom <= at_top * 4 + Duration::from_millis(1), "lookup at the bottom {at_bottom:?} vs top {at_top:?}");
}
