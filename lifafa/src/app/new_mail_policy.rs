//! Which of the new mail that just arrived is announced under the suite's
//! notification policy (#3290). Apart from the window, so that it can be
//! tested without one.

use crate::desktop::notification_policy::{NotificationKind, NotificationPolicy};
use crate::models::Message;

/// The message a new-mail notification leads with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Lead<'a> {
    /// Still in the inbox.
    Inbox(&'a Message),
    /// Filed by a filter, into the folder at this path.
    Filed(&'a Message, &'a str),
}

/// New mail, sorted by what the policy says about it.
#[derive(Debug)]
pub(super) struct Selected<'a> {
    /// What to announce, and how many *other* messages it speaks for.
    pub(super) announce: Option<(Lead<'a>, usize)>,
    /// The messages not announced, those still in the inbox and those filed.
    pub(super) silenced: Vec<&'a Message>,
    pub(super) silenced_filed: Vec<&'a (Message, String)>,
}

/// Sort the new mail: a silenced message neither leads the notification nor
/// counts among its others.
pub(super) fn select<'a>(
    policy: NotificationPolicy,
    fresh: Vec<&'a Message>,
    fresh_filed: Vec<&'a (Message, String)>,
    own: &[String],
) -> Selected<'a> {
    let allowed = |m: &Message| {
        policy.allows(if addressed_to(m, own) {
            NotificationKind::AddressedMail
        } else {
            NotificationKind::OtherMail
        })
    };
    let (fresh, silenced): (Vec<_>, Vec<_>) = fresh.into_iter().partition(|m| allowed(m));
    let (fresh_filed, silenced_filed): (Vec<_>, Vec<_>) =
        fresh_filed.into_iter().partition(|(m, _)| allowed(m));

    let others = (fresh.len() + fresh_filed.len()).saturating_sub(1);
    let newest = fresh.into_iter().max_by_key(|m| m.timestamp);
    let newest_filed = fresh_filed.into_iter().max_by_key(|(m, _)| m.timestamp);
    let lead = match (newest, newest_filed) {
        // The newest arrival is still in the inbox: anchor there. Ties go
        // to the inbox copy, whose click target and action buttons work.
        (Some(m), nf) if nf.is_none_or(|(f, _)| f.timestamp <= m.timestamp) => Some(Lead::Inbox(m)),
        (_, Some((m, dest))) => Some(Lead::Filed(m, dest)),
        _ => None,
    };
    Selected {
        announce: lead.map(|lead| (lead, others)),
        silenced,
        silenced_filed,
    }
}

/// Whether one of the user's `own` addresses is in the message's To.
fn addressed_to(m: &Message, own: &[String]) -> bool {
    crate::worker::parse_recipients(&m.to)
        .iter()
        .any(|(_, addr)| super::prefill::is_own_address(addr, own))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::msg;

    fn own() -> Vec<String> {
        vec!["me@example.org".into(), "alias@example.net".into()]
    }

    fn mail(uid: u32, to: &str) -> Message {
        let mut m = msg(1, 1, uid);
        m.to = to.into();
        m.timestamp = i64::from(uid);
        m
    }

    fn uids(messages: &[&Message]) -> Vec<u32> {
        messages.iter().map(|m| m.uid).collect()
    }

    #[test]
    fn addressed_to_me_means_an_own_address_in_to() {
        for (to, expected) in [
            ("me@example.org", true),
            ("ann@example.org, Me@Example.ORG", true),
            ("\"Doe, Jo\" <alias@example.net>", true),
            ("me+shop@example.org", true),
            ("list@lists.example.org", false),
            ("notme@example.org", false),
            ("\"me@example.org\" <ann@example.org>", false),
            ("", false),
        ] {
            assert_eq!(addressed_to(&mail(1, to), &own()), expected, "{to:?}");
        }
        let mut in_cc = mail(1, "ann@example.org");
        in_cc.cc = "me@example.org".into();
        assert!(!addressed_to(&in_cc, &own()), "only in Cc");
    }

    #[test]
    fn all_announces_the_newest_and_counts_the_rest() {
        let (mine, list) = (mail(1, "me@example.org"), mail(2, "list@example.com"));
        let filed = (mail(3, "list@example.com"), "Lists".to_string());
        let s = select(
            NotificationPolicy::All,
            vec![&mine, &list],
            vec![&filed],
            &own(),
        );
        assert_eq!(s.announce, Some((Lead::Filed(&filed.0, "Lists"), 2)));
        assert!(s.silenced.is_empty() && s.silenced_filed.is_empty());
    }

    #[test]
    fn a_tie_goes_to_the_inbox_copy() {
        let inbox = mail(1, "me@example.org");
        let filed = (inbox.clone(), "Work".to_string());
        let s = select(NotificationPolicy::All, vec![&inbox], vec![&filed], &own());
        assert_eq!(s.announce, Some((Lead::Inbox(&inbox), 1)));
    }

    #[test]
    fn silenced_mail_neither_leads_nor_counts() {
        let first = mail(1, "me@example.org");
        let second = mail(2, "Me <alias@example.net>");
        let list = mail(3, "list@example.com");
        let filed = (mail(4, "list@example.com"), "Lists".to_string());
        let s = select(
            NotificationPolicy::Mentions,
            vec![&first, &second, &list],
            vec![&filed],
            &own(),
        );
        assert_eq!(s.announce, Some((Lead::Inbox(&second), 1)));
        // Left for the codes-only path.
        assert_eq!(uids(&s.silenced), [3]);
        assert_eq!(s.silenced_filed, [&filed]);
    }

    #[test]
    fn filed_mail_to_me_leads_over_newer_silenced_inbox_mail() {
        let list = mail(9, "list@example.com");
        let filed = (mail(4, "me@example.org"), "Work".to_string());
        let s = select(
            NotificationPolicy::Mentions,
            vec![&list],
            vec![&filed],
            &own(),
        );
        assert_eq!(s.announce, Some((Lead::Filed(&filed.0, "Work"), 0)));
    }

    #[test]
    fn nothing_to_me_or_none_announces_nothing() {
        let list = mail(1, "list@example.com");
        let s = select(NotificationPolicy::Mentions, vec![&list], vec![], &own());
        assert_eq!(s.announce, None);
        assert_eq!(uids(&s.silenced), [1]);

        let mine = mail(2, "me@example.org");
        let s = select(NotificationPolicy::None, vec![&mine], vec![], &own());
        assert_eq!(s.announce, None);
        assert_eq!(uids(&s.silenced), [2]);
    }

    /// The badge's arrivals are counted whatever is announced: this guards
    /// against the policy being wired into them.
    #[test]
    fn counts_do_not_read_the_policy() {
        let source = include_str!("events_messages.rs");
        let from = source.find("fn note_inbox_arrivals").unwrap();
        let body = &source[from..];
        let body = &body[..body.find("\n    }\n").unwrap()];
        assert!(body.contains("self.arrivals.note("));
        assert!(!body.to_lowercase().contains("policy"));
        for counts in [include_str!("counts.rs"), include_str!("view_counts.rs")] {
            assert!(!counts.contains("notification_policy"));
        }
    }
}
