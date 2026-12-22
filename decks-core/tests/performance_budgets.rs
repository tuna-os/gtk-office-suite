//! Performance budgets for an image-heavy deck (#1208).
//!
//! performance-accessibility.md row 1 asks for image-heavy decks among the
//! representative documents, and row 2 for p50/p95 budgets. Pictures are
//! what makes a real deck heavy: each slide here carries a title, a text
//! box and a ~360 KB picture (400×300, uncompressed, so the bytes are what
//! a photo costs), and the deck is saved and reopened as PPTX and ODP.
//!
//! Budgets are set well above what a CI runner takes, so they catch
//! accidental per-picture work, not noise. Measured on the development
//! container (debug build, 5 samples) when they were set, p50 for the
//! 30-slide deck: PPTX save 0.08 s, open 0.12 s; ODP save 0.07 s, open
//! 0.08 s.
//!
//! Writing this found the PPTX writer deflating every picture again: a
//! 30-slide save took 2.8 s against ODP's 0.07 s. Pictures are stored now,
//! as ODP's already were, and the 1.5 s budget fails the old behaviour.

use std::hint::black_box;
use std::time::{Duration, Instant};

use suite_common_core::perf_budget::{gated_sample, scaled};

mod support;
use support::{deck, pictures};

const SAMPLES: usize = 5;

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
fn an_image_heavy_deck_saves_and_opens_within_budget() {
    let picture_dir = tempfile::tempdir().unwrap();
    let dir = in_memory_dir();
    for (slides, save_budget, open_budget) in [(5, 1_000, 1_000), (30, 1_500, 2_000)] {
        let d = deck(slides, picture_dir.path());
        for format in ["pptx", "odp"] {
            let path = dir.path().join(format!("deck-{slides}.{format}"));
            let path = path.to_str().unwrap();
            measure(&format!("{slides}-slide {format} save"), Duration::from_millis(save_budget), || {
                decks_core::write_deck(path, &d).expect("save");
            });
            measure(&format!("{slides}-slide {format} open"), Duration::from_millis(open_budget), || {
                let back = decks_core::read_deck(path).expect("open");
                assert_eq!(pictures(&back), slides, "{format} lost pictures");
                black_box(back);
            });
            // A container's /dev/shm is 64 MB by default.
            std::fs::remove_file(path).unwrap();
        }
    }
}
