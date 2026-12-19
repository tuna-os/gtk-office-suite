//! The ledger of what the app believes from a room's own bridge state
//! (#2969).
//!
//! A room's bridge info (`m.bridge`) and room features
//! (`com.beeper.room_features`) are room state: whoever may send state in the
//! room can write them, and nothing in them shows that a bridge exists. A
//! feature that takes them at their word, for something only a bridge of the
//! user's account should be able to say, hands its effect to every member
//! with state power (`docs/design/bridges-and-beeper.md`, section 5).
//!
//! This test finds every place in the app (`mandelbrot/src`) that reads that
//! state and compares the list with `room_state_trust.ledger` beside this
//! file. A place that is not in the ledger fails the test, so a new feature
//! cannot land before its author has written down what it trusts the room
//! with, and the reviewer sees that line in the diff. A place of the class
//! `account` also has to call one of the own-bridge rules ([`RULES`]).
//!
//! The search is by text: it knows the names in [`READERS`], not types. So
//! it also stops at the `bridge()` of a login or a dialog, which is the
//! account's bridge and gets the class `not-room`. It does not see a
//! property binding in a `.blp` file, which can only show a value, nor a
//! function that is handed a `RoomBridge` by its caller, whose caller it
//! does see.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::Path,
};

/// The ledger: one line per place, `class file function reader # why`.
const LEDGER: &str = include_str!("room_state_trust.ledger");

/// How the app reads what a room's state says about its bridge: the calls
/// on a room or its `RoomBridge`, and the fields behind them inside `Room`.
const READERS: &[&str] = &[
    "bridge_features()",
    "is_bridge_sender(",
    "is_bridge_user(",
    ".bridge()",
    ".is_bridged()",
    ".bridge.borrow()",
    ".bridge_features.borrow()",
];

/// What a place may do with the room's word.
const CLASSES: &[(&str, &str)] = &[
    (
        "shows",
        "only displays what the room says about its bridge (a name, an icon, a link, a row), \
         or passes that on to the user's own bridge list",
    ),
    (
        "own-send",
        "only limits or shapes what the user sends or starts in that same room",
    ),
    (
        "bridge-user",
        "believes that a member is one of the room's bridge's accounts (its bot, or anyone on \
         the bot's server), so that member's own events, profile or membership are read \
         differently; it must not take anything from the user or send anything",
    ),
    (
        "account",
        "takes something from the user, changes what another chat is, or sends something to a \
         bridge: it must call one of the own-bridge rules",
    ),
    (
        "passes-on",
        "hands the value on unchanged or stores it; its callers are in this ledger under the \
         reader's name",
    ),
    (
        "not-room",
        "the name matched, but the value is not a room's state (the account's bridge of a \
         login or a dialog)",
    ),
];

/// The own-bridge rules: each lets the room's word count only for a bridge
/// of the account. `says_dm` and `limits_room_powers` take whether the
/// bridge is a managed one, `may_send` guards secrets in bot commands, and
/// only a managed bridge has a provisioning client.
const RULES: &[&str] = &[
    "says_dm(",
    "limits_room_powers(",
    "may_send(",
    "provisioning_client(",
];

/// A place that reads room bridge state.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Site {
    /// The file, relative to `mandelbrot/src`.
    file: String,
    /// The function the read is in: the nearest `fn` above it.
    function: String,
    /// Which of [`READERS`] it calls.
    reader: String,
}

impl Site {
    fn new(file: &str, function: &str, reader: &str) -> Self {
        Self {
            file: file.to_owned(),
            function: function.to_owned(),
            reader: reader.to_owned(),
        }
    }
}

/// What the search found in the app's sources.
#[derive(Debug, Default)]
struct Scan {
    sites: BTreeSet<Site>,
    /// The code of each function, by file and name, for the rule check.
    bodies: BTreeMap<(String, String), String>,
    files: usize,
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The name of the function that `code` starts to define, if any.
fn function_name(code: &str) -> Option<&str> {
    code.match_indices("fn ").find_map(|(at, _)| {
        if code[..at].chars().next_back().is_some_and(is_ident) {
            return None;
        }
        let rest = code[at + 3..].trim_start();
        let end = rest.find(|c| !is_ident(c)).unwrap_or(rest.len());
        (end > 0).then(|| &rest[..end])
    })
}

/// Whether `code` calls `reader`: the name is there, it is not the tail of a
/// longer name, and the line is not the reader's own definition.
fn calls(code: &str, reader: &str) -> bool {
    // A reader that starts with a dot is a whole name already.
    let whole_name = reader.starts_with('.');
    code.match_indices(reader).any(|(at, _)| {
        let before = &code[..at];
        (whole_name || !before.chars().next_back().is_some_and(is_ident))
            && !before.ends_with("fn ")
    })
}

/// The code of `text` without comment lines, one statement part per entry:
/// a line that starts with a dot continues the call chain of the line
/// before it, as rustfmt breaks `self.bridge.borrow()` over three lines.
fn code_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let code = line.trim();
        if code.starts_with("//") {
            continue;
        }
        match lines.last_mut() {
            Some(last) if code.starts_with('.') => last.push_str(code),
            _ => lines.push(code.to_owned()),
        }
    }
    lines
}

/// Add what one source file reads to `scan`.
fn scan_source(file: &str, text: &str, scan: &mut Scan) {
    let lines = code_lines(text);
    let mut function = "-";
    for code in &lines {
        if let Some(name) = function_name(code) {
            function = name;
        }
        let body = scan
            .bodies
            .entry((file.to_owned(), function.to_owned()))
            .or_default();
        body.push_str(code);
        body.push('\n');
        for reader in READERS {
            if calls(code, reader) {
                scan.sites.insert(Site::new(file, function, reader));
            }
        }
    }
    scan.files += 1;
}

/// Search every `.rs` file under `dir`.
fn scan_dir(root: &Path, dir: &Path, scan: &mut Scan) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            scan_dir(root, &path, scan);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let file = path
                .strip_prefix(root)
                .expect("under the root")
                .to_string_lossy()
                .replace('\\', "/");
            scan_source(&file, &text, scan);
        }
    }
}

fn scan_app() -> Scan {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src");
    let mut scan = Scan::default();
    scan_dir(&root, &root, &mut scan);
    assert!(
        scan.files > 100,
        "only {} source files under {}: is this still the app's source tree?",
        scan.files,
        root.display()
    );
    scan
}

/// The ledger's lines: the class of each place. Panics on a line that is
/// not `class file function reader # why`.
fn parse_ledger(text: &str) -> BTreeMap<Site, String> {
    let mut ledger = BTreeMap::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let number = number + 1;
        let (fields, why) = line
            .split_once(" # ")
            .unwrap_or_else(|| panic!("ledger line {number} has no ` # why`: {line}"));
        assert!(
            why.trim().len() >= 10,
            "ledger line {number} does not say why: {line}"
        );
        let fields: Vec<&str> = fields.split_whitespace().collect();
        let [class, file, function, reader] = fields[..] else {
            panic!("ledger line {number} is not `class file function reader # why`: {line}");
        };
        assert!(
            CLASSES.iter().any(|(name, _)| *name == class),
            "ledger line {number} has the unknown class `{class}`.\n{}",
            classes_help()
        );
        assert!(
            READERS.contains(&reader),
            "ledger line {number} names `{reader}`, which is not one of the readers {READERS:?}"
        );
        let site = Site::new(file, function, reader);
        assert!(
            ledger.insert(site, class.to_owned()).is_none(),
            "ledger line {number} repeats an earlier line: {line}"
        );
    }
    ledger
}

fn classes_help() -> String {
    let mut help = String::from("The classes:\n");
    for (name, meaning) in CLASSES {
        writeln!(help, "  {name}: {meaning}").expect("writing to a string");
    }
    help
}

#[test]
fn every_reader_of_room_bridge_state_is_in_the_ledger() {
    let scan = scan_app();
    let ledger = parse_ledger(LEDGER);

    let missing: Vec<&Site> = scan
        .sites
        .iter()
        .filter(|site| !ledger.contains_key(*site))
        .collect();
    let mut message = String::new();
    if !missing.is_empty() {
        message.push_str(
            "These places read what a room's state says about its bridge and are not in \
             mandelbrot/bridges/tests/room_state_trust.ledger.\nRoom state is written by \
             whoever may send state in the room, not only by a bridge. Add a line for each, \
             with its class in place of CLASS and what it does with the room's word after \
             the `#`:\n\n",
        );
        for site in &missing {
            writeln!(
                message,
                "CLASS  {}  {}  {}  # why",
                site.file, site.function, site.reader
            )
            .expect("writing to a string");
        }
        message.push('\n');
        message.push_str(&classes_help());
    }

    let gone: Vec<&Site> = ledger
        .keys()
        .filter(|site| !scan.sites.contains(*site))
        .collect();
    if !gone.is_empty() {
        message.push_str(
            "\nThese ledger lines name a place that no longer reads room bridge state (the \
             code moved, was renamed or is gone). Take them out, or move them to where the \
             read is now:\n\n",
        );
        for site in &gone {
            writeln!(message, "{}  {}  {}", site.file, site.function, site.reader)
                .expect("writing to a string");
        }
    }
    assert!(message.is_empty(), "\n{message}");
}

#[test]
fn a_place_of_the_class_account_calls_an_own_bridge_rule() {
    let scan = scan_app();
    let ledger = parse_ledger(LEDGER);
    let mut accounts = 0;
    for (site, class) in &ledger {
        if class != "account" {
            continue;
        }
        accounts += 1;
        let body = scan
            .bodies
            .get(&(site.file.clone(), site.function.clone()))
            .map_or("", String::as_str);
        assert!(
            RULES.iter().any(|rule| body.contains(rule)),
            "{} `{}` has the class `account` in the ledger, but calls none of the own-bridge \
             rules {RULES:?}. Without one, whoever may send state in a room decides what \
             this does.",
            site.file,
            site.function
        );
    }
    // The rules this was written for are still found where they were.
    assert!(accounts >= 3, "only {accounts} `account` lines are left");
}

#[test]
fn the_search_finds_calls_and_not_definitions_or_comments() {
    let source = "\
impl Room {
    /// Mentions room.bridge_features() in a comment.
    pub(crate) fn is_bridge_sender(&self, user: &UserId) -> bool {
        self.bridge
            .borrow()
            .as_ref()
            .is_some_and(|bridge| bridge.is_bridge_user(user))
    }

    fn update(&self) {
        // if room.is_bridged() {
        let limits = self.room().bridge_power_limits();
        let features = room.bridge_features();
        let name = room
            .bridge()
            .map(|bridge| bridge.network_name());
        self.set_bridge_features();
        let known = manager.bridge(&bot);
        let f: fn(&RoomFeatures) -> bool = pick;
    }

    async fn load<T: Send>(&self) {
        if self.is_bridged() && !self.is_bridge_sender(&sender) {}
        let own = self.bridge.borrow().is_some() || self.bridge_features.borrow().is_some();
    }
}
";
    let mut scan = Scan::default();
    scan_source("a.rs", source, &mut scan);
    let found: Vec<(&str, &str)> = scan
        .sites
        .iter()
        .map(|site| (site.function.as_str(), site.reader.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("is_bridge_sender", ".bridge.borrow()"),
            ("is_bridge_sender", "is_bridge_user("),
            ("load", ".bridge.borrow()"),
            ("load", ".bridge_features.borrow()"),
            ("load", ".is_bridged()"),
            ("load", "is_bridge_sender("),
            ("update", ".bridge()"),
            ("update", "bridge_features()"),
        ]
    );
    // The code of a function is kept for the rule check, without comments.
    let update = &scan.bodies[&("a.rs".to_owned(), "update".to_owned())];
    assert!(update.contains("bridge_power_limits()") && !update.contains("is_bridged"));
}

#[test]
fn a_ledger_line_needs_a_known_class_and_a_reason() {
    let line = "shows  a.rs  update  .bridge()  # the network's name in a label";
    let ledger = parse_ledger(&format!("# A comment.\n\n{line}\n"));
    assert_eq!(
        ledger.get(&Site::new("a.rs", "update", ".bridge()")),
        Some(&"shows".to_owned())
    );
    for bad in [
        "shows  a.rs  update  .bridge()",
        "shows  a.rs  update  .bridge()  # ",
        "fine  a.rs  update  .bridge()  # the network's name in a label",
        "shows  a.rs  update  # the network's name in a label",
        "shows  a.rs  update  .info()  # the network's name in a label",
    ] {
        let parsed = std::panic::catch_unwind(|| parse_ledger(bad));
        assert!(parsed.is_err(), "accepted: {bad}");
    }
    let twice = format!("{line}\n{line}\n");
    assert!(std::panic::catch_unwind(|| parse_ledger(&twice)).is_err());
}
