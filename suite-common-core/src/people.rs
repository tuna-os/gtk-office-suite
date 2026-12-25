// people.rs — the GTK-free half of the suite's person picker (INTEGRATION-PLAN A7).
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Letters' recipient chips, Decks, Tables and Lifafa's composer all want the
// same thing: type a few letters, see the people (and the address of theirs)
// that match, best first. The contacts themselves come from Evolution Data
// Server in a GTK shell; this module is what that shell hands the people to,
// so the matching and the ordering are one tested rule instead of one per app.

/// A person as the picker sees them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Person {
    pub name: String,
    pub emails: Vec<String>,
}

/// One row of the picker: a person and one of their addresses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Suggestion {
    pub name: String,
    pub email: String,
}

impl Suggestion {
    /// The `Name <address>` form a recipient field holds, or the bare address
    /// when there is no name.
    pub fn display(&self) -> String {
        if self.name.is_empty() {
            self.email.clone()
        } else {
            format!("{} <{}>", self.name, self.email)
        }
    }
}

/// A contact who can be reached on Matrix: their name and their user IDs
/// (`@ada:example.org`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MatrixContact {
    pub name: String,
    pub user_ids: Vec<String>,
}

/// One contact offered for a direct chat: a name and one Matrix user ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatrixSuggestion {
    pub name: String,
    pub user_id: String,
}

/// How well one text matches the query, lower is better; `None` for no match.
fn rank(text: &str, query: &str) -> Option<u8> {
    let text = text.to_lowercase();
    if text.starts_with(query) {
        return Some(0);
    }
    // A word inside the text starts with it: "ada" in "Countess Ada Lovelace".
    if text.split(|c: char| !c.is_alphanumeric()).any(|word| !word.is_empty() && word.starts_with(query)) {
        return Some(1);
    }
    text.contains(query).then_some(2)
}

/// The best `limit` suggestions for `query`, best first.
///
/// A person matches by name or by any address; a person with several matching
/// addresses gets one row each, and an address that appears twice (under two
/// people, or twice in the list) is offered once, for the first person who has
/// it. Within a rank the order the people came in is kept, so a caller that
/// sorts its contacts by recent use gets that order back.
pub fn suggest(people: &[Person], query: &str, limit: usize) -> Vec<Suggestion> {
    best_matches(people.iter().map(|p| (p.name.as_str(), p.emails.as_slice())), query, limit, str::to_lowercase)
        .into_iter()
        .map(|(name, email)| Suggestion { name, email })
        .collect()
}

/// The ranking behind `suggest` and `suggest_matrix`, over (name, addresses)
/// pairs. Two addresses with the same `key` are the same address.
fn best_matches<'a>(
    people: impl Iterator<Item = (&'a str, &'a [String])>,
    query: &str,
    limit: usize,
    key: fn(&str) -> String,
) -> Vec<(String, String)> {
    let query = query.trim().to_lowercase();
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut rows: Vec<(u8, usize, (String, String))> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (position, (name, addresses)) in people.enumerate() {
        let by_name = rank(name, &query);
        for address in addresses {
            let address = address.trim();
            if address.is_empty() {
                continue;
            }
            let Some(best) = [by_name, rank(address, &query)].into_iter().flatten().min() else {
                continue;
            };
            if seen.insert(key(address)) {
                rows.push((best, position, (name.to_string(), address.to_string())));
            }
        }
    }
    rows.sort_by_key(|(rank, position, _)| (*rank, *position));
    rows.into_iter().take(limit).map(|(_, _, row)| row).collect()
}

/// The person one vCard describes, as an address book hands it over (what
/// Evolution Data Server stores and returns): the formatted name (`FN`, or
/// the structured `N` when there is none) and every `EMAIL`. `None` for a
/// card that has no address to offer, and for a contact *group* (`X-EVOLUTION-LIST`
/// or `KIND:group`), which is a list of people and not one.
///
/// Folded lines (a continuation starts with a space or tab) are joined first,
/// parameters (`EMAIL;TYPE=work:...`, `item1.EMAIL:...`) are ignored, and the
/// `\,` `\;` `\\` and `\n` escapes are undone.
pub fn from_vcard(vcard: &str) -> Option<Person> {
    let card = parse_card(vcard)?;
    (!card.emails.is_empty()).then_some(Person { name: card.name, emails: card.emails })
}

/// What the suite reads from one vCard.
struct Card {
    name: String,
    emails: Vec<String>,
    matrix_ids: Vec<String>,
}

/// Read one vCard; `None` for a contact group.
fn parse_card(vcard: &str) -> Option<Card> {
    let mut lines: Vec<String> = Vec::new();
    for raw in vcard.lines() {
        match (raw.strip_prefix(' ').or_else(|| raw.strip_prefix('\t')), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => lines.push(raw.to_string()),
        }
    }
    let unescape = |v: &str| {
        let mut out = String::new();
        let mut chars = v.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        }
        out.trim().to_string()
    };
    let mut full_name = String::new();
    let mut structured = String::new();
    let mut emails = Vec::new();
    let mut matrix_ids: Vec<String> = Vec::new();
    for line in &lines {
        let Some((head, value)) = line.split_once(':') else { continue };
        // "item1.EMAIL;TYPE=work" -> "EMAIL"
        let name = head.split(';').next().unwrap_or("");
        let name = name.rsplit('.').next().unwrap_or(name).to_ascii_uppercase();
        match name.as_str() {
            "FN" if full_name.is_empty() => full_name = unescape(value),
            "N" if structured.is_empty() => {
                // family;given;additional;prefix;suffix -> "given additional family"
                let parts: Vec<&str> = value.split(';').collect();
                let get = |i: usize| parts.get(i).map(|p| unescape(p)).unwrap_or_default();
                structured = [get(1), get(2), get(0)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
            }
            "EMAIL" => {
                let email = unescape(value);
                if !email.is_empty() {
                    emails.push(email);
                }
            }
            "IMPP" | "X-MATRIX" => {
                let value = unescape(value);
                let id = if name == "IMPP" { matrix_uri_user_id(&value) } else { valid_user_id(&value) };
                if let Some(id) = id.filter(|id| !matrix_ids.contains(id)) {
                    matrix_ids.push(id);
                }
            }
            "KIND" if value.trim().eq_ignore_ascii_case("group") => return None,
            "X-EVOLUTION-LIST" => return None,
            _ => {}
        }
    }
    let name = if full_name.is_empty() { structured } else { full_name };
    Some(Card { name, emails, matrix_ids })
}

/// The Matrix contact one vCard describes: the name `from_vcard` reads and
/// every valid Matrix user ID, each once. `None` for a card without one, and
/// for a contact group. An email address is not needed.
///
/// An ID is read from an `IMPP` with a `matrix:` URI, either the Matrix
/// specification's `matrix:u/ada:example.org` or the `matrix:@ada:example.org`
/// Evolution Data Server writes in vCard 4.0, and from `X-MATRIX`, the bare
/// `@ada:example.org` it writes in vCard 3.0. A malformed ID is left out.
pub fn matrix_from_vcard(vcard: &str) -> Option<MatrixContact> {
    let card = parse_card(vcard)?;
    (!card.matrix_ids.is_empty()).then_some(MatrixContact { name: card.name, user_ids: card.matrix_ids })
}

/// The best `limit` Matrix contacts for `query`, best first, by the rules of
/// `suggest`. Only the list given is searched: nothing leaves the machine.
pub fn suggest_matrix(people: &[MatrixContact], query: &str, limit: usize) -> Vec<MatrixSuggestion> {
    // User IDs are compared exactly: older ones may differ only in case.
    best_matches(people.iter().map(|p| (p.name.as_str(), p.user_ids.as_slice())), query, limit, str::to_string)
        .into_iter()
        .map(|(name, user_id)| MatrixSuggestion { name, user_id })
        .collect()
}

/// The user ID in a `matrix:` URI, or `None` when it names something else (a
/// room, an event) or is malformed.
fn matrix_uri_user_id(uri: &str) -> Option<String> {
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("matrix") {
        return None;
    }
    if rest.starts_with('@') {
        return valid_user_id(rest);
    }
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let id = path.strip_prefix("u/")?;
    // A further segment is not part of the ID: a "/" inside one is "%2F".
    if id.contains('/') {
        return None;
    }
    valid_user_id(&format!("@{}", percent_decode(id)?))
}

fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let high = char::from(bytes.next()?).to_digit(16)?;
        let low = char::from(bytes.next()?).to_digit(16)?;
        out.push((high * 16 + low) as u8);
    }
    String::from_utf8(out).ok()
}

/// `id` when it is a Matrix user ID, `@localpart:server`: at most 255 bytes, a
/// localpart of visible ASCII (the specification's historical set, wider than
/// what new accounts may use) and a host name or address with an optional port.
fn valid_user_id(id: &str) -> Option<String> {
    let (localpart, server) = id.strip_prefix('@')?.split_once(':')?;
    let (host_ok, port) = if let Some(rest) = server.strip_prefix('[') {
        let (address, port) = rest.split_once(']')?;
        (address.parse::<std::net::Ipv6Addr>().is_ok(), port)
    } else {
        let (host, port) = server.split_at(server.find(':').unwrap_or(server.len()));
        (!host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')), port)
    };
    let port_ok = port.is_empty()
        || port.strip_prefix(':').is_some_and(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()));
    let localpart_ok = !localpart.is_empty() && localpart.bytes().all(|b| b.is_ascii_graphic());
    (id.len() <= 255 && localpart_ok && host_ok && port_ok).then(|| id.to_string())
}

/// The Evolution Data Server query for every contact with an address: the
/// picker has no use for the others, and a book of thousands is cheaper to
/// read without them.
pub const EDS_QUERY_WITH_EMAIL: &str = "(exists \"email\")";

/// The Evolution Data Server query for every contact, the form its own
/// `e_book_query_any_field_contains ("")` gives. EDS has no query for "has a
/// Matrix ID" that covers every form `matrix_from_vcard` reads.
pub const EDS_QUERY_ALL: &str = "(contains \"x-evolution-any-field\" \"\")";

/// The newest of the versioned bus names `names` holds for `prefix`: EDS
/// suffixes its interfaces with a number that grows across releases
/// (`org.gnome.evolution.dataserver.AddressBook10`, `…Sources5`), so the
/// name has to be looked up, and the highest wins when several are listed.
pub fn eds_bus_name(names: &[String], prefix: &str) -> Option<String> {
    names
        .iter()
        .filter_map(|name| Some((name.strip_prefix(prefix)?.parse::<u32>().ok()?, name)))
        .max_by_key(|(version, _)| *version)
        .map(|(_, name)| name.clone())
}

/// The UIDs of the address books among the EDS registry's sources, given as
/// (UID, key file): a source with an `[Address Book]` group, unless its
/// `[Data Source]` group says `Enabled=false` (what GNOME Online Accounts
/// writes when Contacts is switched off for an account). Only that group's
/// `Enabled` counts; other groups have keys of the same name.
pub fn eds_address_books(sources: &[(String, String)]) -> Vec<String> {
    sources
        .iter()
        .filter(|(_, data)| {
            let mut group = "";
            let mut is_book = false;
            let mut disabled = false;
            for line in data.lines().map(str::trim) {
                if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                    group = name;
                    is_book |= name == "Address Book";
                } else if group == "Data Source" {
                    if let Some((key, value)) = line.split_once('=') {
                        if key.trim() == "Enabled" && value.trim().eq_ignore_ascii_case("false") {
                            disabled = true;
                        }
                    }
                }
            }
            is_book && !disabled
        })
        .map(|(uid, _)| uid.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, emails: &[&str]) -> Person {
        Person { name: name.into(), emails: emails.iter().map(|e| e.to_string()).collect() }
    }

    fn emails(rows: &[Suggestion]) -> Vec<&str> {
        rows.iter().map(|s| s.email.as_str()).collect()
    }

    #[test]
    fn a_name_prefix_beats_a_word_inside_the_name() {
        let people = [person("Countess Ada Lovelace", &["countess@example.org"]), person("Ada Yonath", &["yonath@example.org"])];
        assert_eq!(emails(&suggest(&people, "ada", 10)), ["yonath@example.org", "countess@example.org"]);
    }

    #[test]
    fn matching_is_case_insensitive_and_trims_the_query() {
        let people = [person("Grace Hopper", &["grace@example.org"])];
        assert_eq!(emails(&suggest(&people, "  GRA ", 10)), ["grace@example.org"]);
    }

    #[test]
    fn an_address_can_match_when_the_name_does_not() {
        let people = [person("G. Hopper", &["navy@example.org"])];
        assert_eq!(emails(&suggest(&people, "navy", 10)), ["navy@example.org"]);
    }

    #[test]
    fn each_matching_address_of_a_person_is_a_row() {
        let people = [person("Ada", &["ada@home.example", "ada@work.example"])];
        assert_eq!(emails(&suggest(&people, "ada", 10)), ["ada@home.example", "ada@work.example"]);
    }

    #[test]
    fn an_address_is_offered_once_for_the_first_person_who_has_it() {
        let people = [person("Ada", &["shared@example.org"]), person("Ada L.", &["Shared@Example.org"])];
        let rows = suggest(&people, "ada", 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Ada");
    }

    #[test]
    fn the_order_people_came_in_is_kept_within_a_rank() {
        let people = [person("Bea", &["b@example.org"]), person("Beatrice", &["bt@example.org"]), person("Abe", &["a@example.org"])];
        assert_eq!(emails(&suggest(&people, "be", 10)), ["b@example.org", "bt@example.org", "a@example.org"]);
    }

    #[test]
    fn the_limit_applies_after_ranking() {
        let people = [person("Xavier Ada", &["x@example.org"]), person("Ada", &["a@example.org"])];
        assert_eq!(emails(&suggest(&people, "ada", 1)), ["a@example.org"]);
    }

    #[test]
    fn nothing_typed_suggests_nothing() {
        let people = [person("Ada", &["a@example.org"])];
        assert!(suggest(&people, "", 10).is_empty());
        assert!(suggest(&people, "   ", 10).is_empty());
        assert!(suggest(&people, "ada", 0).is_empty());
    }

    #[test]
    fn people_without_addresses_are_not_suggested() {
        let people = [person("Ada", &[]), person("Ada B", &["  "])];
        assert!(suggest(&people, "ada", 10).is_empty());
    }

    #[test]
    fn display_is_the_recipient_field_form() {
        let named = Suggestion { name: "Ada Lovelace".into(), email: "ada@example.org".into() };
        let bare = Suggestion { name: String::new(), email: "ada@example.org".into() };
        assert_eq!(named.display(), "Ada Lovelace <ada@example.org>");
        assert_eq!(bare.display(), "ada@example.org");
    }
    #[test]
    fn a_vcard_gives_its_name_and_every_address() {
        let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ada Lovelace\r\nN:Lovelace;Ada;;;\r\nEMAIL;TYPE=HOME:ada@home.example\r\nitem1.EMAIL;TYPE=WORK:ada@work.example\r\nEND:VCARD\r\n";
        assert_eq!(from_vcard(card), Some(person("Ada Lovelace", &["ada@home.example", "ada@work.example"])));
    }

    #[test]
    fn a_card_without_a_formatted_name_uses_the_structured_one() {
        let card = "BEGIN:VCARD\nN:Hopper;Grace;Brewster;;\nEMAIL:grace@example.org\nEND:VCARD\n";
        assert_eq!(from_vcard(card).unwrap().name, "Grace Brewster Hopper");
    }

    #[test]
    fn folded_lines_and_escapes_are_undone() {
        let card = "BEGIN:VCARD\nFN:Lovelace\\, Augusta\n Ada\nEMAIL:ada@\n example.org\nEND:VCARD\n";
        let person = from_vcard(card).unwrap();
        assert_eq!(person.name, "Lovelace, AugustaAda");
        assert_eq!(person.emails, ["ada@example.org"]);
    }

    #[test]
    fn a_card_with_no_address_and_a_group_are_not_people_to_pick() {
        assert_eq!(from_vcard("BEGIN:VCARD\nFN:No Mail\nEND:VCARD\n"), None);
        assert_eq!(from_vcard("BEGIN:VCARD\nFN:Team\nKIND:group\nEMAIL:team@example.org\nEND:VCARD\n"), None);
        assert_eq!(from_vcard("BEGIN:VCARD\nFN:Team\nX-EVOLUTION-LIST:TRUE\nEMAIL:team@example.org\nEND:VCARD\n"), None);
    }
    #[test]
    fn the_newest_eds_interface_is_used() {
        let names: Vec<String> = ["org.gnome.evolution.dataserver.AddressBook9", "org.freedesktop.DBus",
            "org.gnome.evolution.dataserver.AddressBook10", "org.gnome.evolution.dataserver.AddressBookX"]
            .iter().map(|s| s.to_string()).collect();
        assert_eq!(
            eds_bus_name(&names, "org.gnome.evolution.dataserver.AddressBook").as_deref(),
            Some("org.gnome.evolution.dataserver.AddressBook10")
        );
        assert_eq!(eds_bus_name(&names, "org.gnome.evolution.dataserver.Sources"), None);
    }

    #[test]
    fn only_enabled_address_books_are_read() {
        let sources = [
            ("system-address-book".to_string(), "[Data Source]\nDisplayName=Personal\nEnabled=true\n\n[Address Book]\nBackendName=local\n".to_string()),
            ("google-off".to_string(), "[Data Source]\nDisplayName=Contacts\nEnabled=false\n\n[Address Book]\nBackendName=google\n".to_string()),
            ("calendar".to_string(), "[Data Source]\nDisplayName=Calendar\n\n[Calendar]\nBackendName=local\n".to_string()),
            // Enabled=false in another group does not switch the book off.
            ("carddav".to_string(), "[Data Source]\nDisplayName=Work\n\n[Address Book]\nBackendName=carddav\n\n[Refresh]\nEnabled=false\n".to_string()),
        ];
        assert_eq!(eds_address_books(&sources), ["system-address-book", "carddav"]);
    }

    fn matrix(name: &str, user_ids: &[&str]) -> MatrixContact {
        MatrixContact { name: name.into(), user_ids: user_ids.iter().map(|id| id.to_string()).collect() }
    }

    fn matrix_card(line: &str) -> Option<MatrixContact> {
        matrix_from_vcard(&format!("BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Ada Lovelace\r\n{line}\r\nEND:VCARD\r\n"))
    }

    #[test]
    fn a_contact_with_a_matrix_id_is_found_by_name() {
        // No EMAIL: a contact known only by their Matrix ID counts too.
        let ada = matrix_card("IMPP;TYPE=home:matrix:u/ada:example.org").unwrap();
        let people = [matrix("Grace Hopper", &["@grace:example.org"]), ada];
        let rows = suggest_matrix(&people, "lovel", 10);
        assert_eq!(rows, [MatrixSuggestion { name: "Ada Lovelace".into(), user_id: "@ada:example.org".into() }]);
    }

    #[test]
    fn every_form_an_address_book_stores_gives_the_matrix_id() {
        for (line, id) in [
            ("IMPP:matrix:u/ada:example.org", "@ada:example.org"),
            ("item1.IMPP;PREF=1:MATRIX:u/ada:example.org:8448?action=chat", "@ada:example.org:8448"),
            ("IMPP:matrix:u/ada%2Fwork:example.org", "@ada/work:example.org"),
            ("IMPP:matrix:u/ada:[2001:db8::1]:8448", "@ada:[2001:db8::1]:8448"),
            // What Evolution Data Server writes: its vCard 4.0 and 3.0 forms.
            ("IMPP:matrix:@ada:example.org", "@ada:example.org"),
            ("X-MATRIX;TYPE=HOME:@ada:example.org", "@ada:example.org"),
        ] {
            assert_eq!(matrix_card(line), Some(matrix("Ada Lovelace", &[id])), "{line}");
        }
    }

    #[test]
    fn a_missing_or_malformed_matrix_id_suggests_nothing() {
        for line in [
            "EMAIL:ada@example.org",
            "IMPP:xmpp:ada@example.org",
            "IMPP:@ada:example.org",
            "IMPP:matrix:",
            "IMPP:matrix:u/",
            "IMPP:matrix:u/ada",
            "IMPP:matrix:u/:example.org",
            "IMPP:matrix:u/ada:",
            "IMPP:matrix:u/ada:exa mple.org",
            "IMPP:matrix:u/a da:example.org",
            "IMPP:matrix:u/ada:example.org:port",
            "IMPP:matrix:u/ada:example.org:",
            "IMPP:matrix:u/ada:[nonsense]",
            "IMPP:matrix:u/ada:example.org/e/event",
            "IMPP:matrix:u/ada%2:example.org",
            "IMPP:matrix:u/ada%ff:example.org",
            "IMPP:matrix:r/room:example.org",
            "IMPP:matrix:roomid/room:example.org",
            "X-MATRIX:ada",
        ] {
            assert_eq!(matrix_card(line), None, "{line}");
        }
        let long = format!("X-MATRIX:@{}:example.org", "a".repeat(255));
        assert_eq!(matrix_card(&long), None);
    }

    #[test]
    fn a_malformed_matrix_id_does_not_hide_a_good_one() {
        let card = "IMPP:matrix:u/broken\r\nIMPP:matrix:u/ada:example.org\r\nX-MATRIX:@ada:example.org";
        assert_eq!(matrix_card(card), Some(matrix("Ada Lovelace", &["@ada:example.org"])));
    }

    #[test]
    fn a_group_has_no_matrix_id_to_offer() {
        assert_eq!(matrix_card("KIND:group\r\nIMPP:matrix:u/ada:example.org"), None);
    }

    #[test]
    fn matrix_ids_that_differ_in_case_are_two_people() {
        let people = [matrix("Ada", &["@ada:example.org"]), matrix("Ada", &["@Ada:example.org", "@ada:example.org"])];
        let ids: Vec<String> = suggest_matrix(&people, "ada", 10).into_iter().map(|s| s.user_id).collect();
        assert_eq!(ids, ["@ada:example.org", "@Ada:example.org"]);
        assert!(suggest_matrix(&people, " ", 10).is_empty());
        assert!(suggest_matrix(&[], "ada", 10).is_empty());
    }
}
