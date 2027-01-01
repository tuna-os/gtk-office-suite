//! What New Direct Chat lists for a search term: the matching contacts of the
//! desktop's address book, then the homeserver's results (#3286).

use std::collections::HashSet;

use ruma::{OwnedMxcUri, OwnedUserId, UserId};
use suite_common::contacts::{MatrixContact, suggest_matrix};

/// The maximum number of contacts to offer.
const MAX_CONTACTS: usize = 5;

/// Where a search result comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchResultSource {
    /// The desktop's address book.
    ///
    /// Nothing about this user may be requested before they are picked: that
    /// would tell the homeserver who is in the address book.
    Contacts,
    /// The search term, which is a user ID.
    SearchTerm,
    /// The homeserver's user directory.
    Server,
}

/// A user found for a search term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SearchResult {
    pub(super) source: SearchResultSource,
    pub(super) user_id: OwnedUserId,
    pub(super) display_name: Option<String>,
    pub(super) avatar_url: Option<OwnedMxcUri>,
}

/// The users to list for the given search term.
///
/// The matching contacts come first, without our own user and without invalid
/// user IDs. They are followed by the user whose ID is the search term, if the
/// server does not know them, and by the server's results. Each user is listed
/// once.
///
/// `server_results` is `None` when the server has not answered, or failed: only
/// contacts are listed then.
pub(super) fn merge_search_results(
    search_term: &str,
    own_user_id: &UserId,
    contacts: &[MatrixContact],
    server_results: Option<&[SearchResult]>,
) -> Vec<SearchResult> {
    // The limit applies to the contacts that can be offered, so not in
    // `suggest_matrix`.
    let mut results: Vec<_> = suggest_matrix(contacts, search_term, usize::MAX)
        .into_iter()
        .filter_map(|contact| {
            let user_id = UserId::parse(contact.user_id).ok()?;
            (user_id != own_user_id).then_some(SearchResult {
                source: SearchResultSource::Contacts,
                user_id,
                display_name: Some(contact.name),
                avatar_url: None,
            })
        })
        .take(MAX_CONTACTS)
        .collect();

    if let Some(server_results) = server_results {
        if let Ok(user_id) = UserId::parse(search_term)
            && !server_results.iter().any(|r| r.user_id == user_id)
        {
            results.push(SearchResult {
                source: SearchResultSource::SearchTerm,
                user_id,
                display_name: None,
                avatar_url: None,
            });
        }

        results.extend_from_slice(server_results);
    }

    let mut seen = HashSet::new();
    results.retain(|result| seen.insert(result.user_id.clone()));
    results
}

#[cfg(test)]
mod tests {
    use ruma::{owned_mxc_uri, user_id};

    use super::{
        SearchResultSource::{Contacts, SearchTerm, Server},
        *,
    };

    fn contact(name: &str, user_ids: &[&str]) -> MatrixContact {
        MatrixContact {
            name: name.to_owned(),
            user_ids: user_ids.iter().map(ToString::to_string).collect(),
        }
    }

    fn server_result(user_id: &str, name: &str) -> SearchResult {
        SearchResult {
            source: SearchResultSource::Server,
            user_id: UserId::parse(user_id).unwrap(),
            display_name: Some(name.to_owned()),
            avatar_url: Some(owned_mxc_uri!("mxc://example.org/avatar")),
        }
    }

    fn merge(
        search_term: &str,
        contacts: &[MatrixContact],
        server_results: Option<&[SearchResult]>,
    ) -> Vec<SearchResult> {
        merge_search_results(
            search_term,
            user_id!("@me:example.org"),
            contacts,
            server_results,
        )
    }

    fn rows(results: &[SearchResult]) -> Vec<(SearchResultSource, &str)> {
        results
            .iter()
            .map(|r| (r.source, r.user_id.as_str()))
            .collect()
    }

    #[test]
    fn contacts_come_before_the_servers_results() {
        let contacts = [contact("Ada Lovelace", &["@ada:example.org"])];
        let server = [server_result("@adam:example.org", "Adam")];

        let results = merge("ada", &contacts, Some(&server));

        assert_eq!(
            rows(&results),
            [
                (Contacts, "@ada:example.org"),
                (Server, "@adam:example.org")
            ]
        );
        // The name is the contact's.
        assert_eq!(results[0].display_name.as_deref(), Some("Ada Lovelace"));
        assert_eq!(results[0].avatar_url, None);
    }

    #[test]
    fn without_contacts_the_list_is_the_servers() {
        let server = [
            server_result("@me:example.org", "Me"),
            server_result("@ada:example.org", "Ada"),
        ];

        assert_eq!(merge("a", &[], Some(&server)), server);
        assert_eq!(merge("@ada:example.org", &[], Some(&server)), server);
        assert_eq!(
            rows(&merge("@bob:example.org", &[], Some(&server))),
            [
                (SearchTerm, "@bob:example.org"),
                (Server, "@me:example.org"),
                (Server, "@ada:example.org")
            ]
        );
        assert_eq!(rows(&merge("a", &[], Some(&[]))), []);
        assert_eq!(rows(&merge("@bob:example.org", &[], None)), []);
    }

    #[test]
    fn contacts_are_kept_when_the_server_has_no_results() {
        let contacts = [contact("Ada", &["@ada:example.org"])];

        for server in [None, Some([].as_slice())] {
            assert_eq!(
                rows(&merge("ada", &contacts, server)),
                [(Contacts, "@ada:example.org")]
            );
        }
        // Someone else's contact card is not a match.
        assert_eq!(rows(&merge("grace", &contacts, None)), []);
    }

    #[test]
    fn a_user_is_listed_once() {
        let contacts = [
            contact("Ada", &["@ada:example.org"]),
            contact("Ada again", &["@ada:example.org"]),
        ];
        let server = [server_result("@ada:example.org", "Countess")];

        for server in [Some(server.as_slice()), Some(&[])] {
            // The contact also replaces the row for a typed user ID.
            for search_term in ["ada", "@ada:example.org"] {
                assert_eq!(
                    rows(&merge(search_term, &contacts, server)),
                    [(Contacts, "@ada:example.org")]
                );
            }
        }
    }

    #[test]
    fn our_own_and_invalid_ids_are_not_offered() {
        let mut user_ids = vec!["@me:example.org"];
        user_ids.extend([
            "ada",
            "@ada",
            "#ada:example.org",
            "@ada:",
            "@ada:exa mple.org",
        ]);
        user_ids.push("@ada:example.org");

        // They do not count towards the limit either.
        assert_eq!(
            rows(&merge("ada", &[contact("Ada", &user_ids)], None)),
            [(Contacts, "@ada:example.org")]
        );
    }

    #[test]
    fn only_a_few_contacts_are_offered() {
        let contacts: Vec<_> = (0..20)
            .map(|i| contact("Ada", &[&format!("@ada{i}:example.org")]))
            .collect();

        assert_eq!(merge("ada", &contacts, None).len(), MAX_CONTACTS);
    }
}
