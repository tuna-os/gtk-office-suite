// SPDX-License-Identifier: GPL-3.0-or-later
//! The client side of one shared document's session (DCP spec 7, RFC-0005
//! 2.1/2.3/2.5), as a state machine with no I/O.
//!
//! A shell owns the sidecar process, the read loop, reply correlation, the
//! replica and every widget. It feeds this type the [`Event`]s it reads and
//! the local deltas it makes, and sends the [`Command`]s this type returns.
//! Only bytes pass through, so no replica type and no GTK type is needed, and
//! Letters, Tables and Decks can share the one set of rules.
//!
//! Text for people (the problem line, the "last update" line) is left to the
//! shell: this type keeps typed data ([`Problem`]) and the shell words it.

use std::collections::BTreeSet;

use crate::protocol::{Author, Command, Event, HeadInfo, Role};

/// Where a document is on its way to being live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The sharer has asked for the document and has no answer yet.
    Sharing,
    /// The joiner has joined and has not seen the genesis.
    AwaitingGenesis,
    /// The genesis is here and is being checked against version zero's file.
    Verifying,
    Live,
}

/// An update of another person that arrived before the document was shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queued {
    pub id: String,
    pub author: Author,
    pub bytes: Vec<u8>,
}

/// Something the person should be told is wrong with the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// A change was refused (by the sidecar's rules, or by this replica).
    Refused(String),
    /// Update `expected` of `author`'s stream never arrived, though `found` did.
    Gap { author: Author, expected: u64, found: u64 },
}

/// What [`DocSession::publish`] decided about one local delta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Publish {
    /// Send this now.
    Send(Command),
    /// The document does not exist yet: the delta waits in the outbox.
    Held,
    /// This person may not edit: nothing is sent.
    ReadOnly,
}

/// What [`DocSession::genesis`] decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenesisOutcome {
    /// Not this document's.
    Ignored,
    /// A repeat or an early one: acknowledge it and do nothing else.
    Acknowledge(Command),
    /// The first one: acknowledge, then fetch version zero's file and check the
    /// genesis against it (`finish_join`).
    Verify { acknowledge: Command, fetch: Command },
}

/// What [`DocSession::receive_update`] decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    /// The document is not live yet: held until [`DocSession::go_live`].
    Queued,
    /// Dry-run it into the replica, then call [`DocSession::applied`] or
    /// [`DocSession::rejected`].
    Apply(Queued),
}

/// What [`DocSession::on_event`] changed, for the shell to react to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing for this session (another document, or an answer nobody waits for).
    Unchanged,
    /// A remote update for [`DocSession::receive_update`]: the shell owns the replica.
    Update(Queued),
    /// The genesis: see [`GenesisOutcome`].
    Genesis(GenesisOutcome),
    /// Heads, people, or the conflict flag changed.
    HeadsChanged,
    /// [`DocSession::problem`] changed.
    ProblemChanged,
}

/// One shared document's state.
#[derive(Clone, Debug)]
pub struct DocSession {
    id: String,
    title: String,
    invite: String,
    role: Role,
    phase: Phase,
    me: String,
    peer: u64,
    genesis: Option<Vec<u8>>,
    queued: Vec<Queued>,
    outbox: Vec<Vec<u8>>,
    people: BTreeSet<String>,
    last_update: Option<String>,
    problem: Option<Problem>,
    heads: Vec<HeadInfo>,
    conflict: bool,
}

impl DocSession {
    fn new(id: String, title: String, invite: String, role: Role, phase: Phase, me: String, peer: u64) -> DocSession {
        DocSession {
            id,
            title,
            invite,
            role,
            phase,
            people: BTreeSet::from([me.clone()]),
            me,
            peer,
            genesis: None,
            queued: Vec::new(),
            outbox: Vec::new(),
            last_update: None,
            problem: None,
            heads: Vec::new(),
            conflict: false,
        }
    }

    /// A sharer who has sent `share` and has no answer yet.
    pub fn sharing(title: String, me: String, peer: u64) -> DocSession {
        DocSession::new(String::new(), title, String::new(), Role::Owner, Phase::Sharing, me, peer)
    }

    /// A joiner whose `join` was answered with `joined`.
    pub fn joined(id: String, title: String, invite: String, role: Role, me: String, peer: u64) -> DocSession {
        DocSession::new(id, title, invite, role, Phase::AwaitingGenesis, me, peer)
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    /// Whether the sidecar has named the document yet (a sharer's has not, until `shared`).
    pub fn has_id(&self) -> bool {
        !self.id.is_empty()
    }
    pub fn is_doc(&self, doc: &str) -> bool {
        self.id == doc
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn invite(&self) -> &str {
        &self.invite
    }
    pub fn role(&self) -> Role {
        self.role
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn is_live(&self) -> bool {
        self.phase == Phase::Live
    }
    /// Live and allowed to publish versions and updates.
    pub fn can_publish(&self) -> bool {
        self.is_live() && self.role >= Role::Editor
    }
    pub fn me(&self) -> &str {
        &self.me
    }
    pub fn peer(&self) -> u64 {
        self.peer
    }
    pub fn people(&self) -> &BTreeSet<String> {
        &self.people
    }
    pub fn heads(&self) -> &[HeadInfo] {
        &self.heads
    }
    pub fn conflict(&self) -> bool {
        self.conflict
    }
    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref()
    }
    pub fn last_update(&self) -> Option<&str> {
        self.last_update.as_deref()
    }

    // ------------------------------------------------------------- sharing

    /// One local delta: out at once, held while the document does not exist
    /// yet, or dropped when this person may not edit.
    pub fn publish(&mut self, delta: Vec<u8>) -> Publish {
        match self.phase {
            Phase::Live if self.role >= Role::Editor => Publish::Send(Command::PublishUpdate { doc: self.id.clone(), bytes: delta }),
            Phase::Live => Publish::ReadOnly,
            _ => {
                self.outbox.push(delta);
                Publish::Held
            }
        }
    }

    /// `shared` answered: the document has an id and is live. Returns what was
    /// edited meanwhile, in order.
    pub fn shared(&mut self, doc: String, invite: String) -> Vec<Command> {
        self.id = doc;
        self.invite = invite;
        self.phase = Phase::Live;
        let outbox = std::mem::take(&mut self.outbox);
        outbox.into_iter().map(|bytes| Command::PublishUpdate { doc: self.id.clone(), bytes }).collect()
    }

    // ------------------------------------------------------------- joining

    /// The genesis event. The first one moves to [`Phase::Verifying`].
    pub fn genesis(&mut self, doc: &str, id: String, base_version: String, author: &Author, bytes: Vec<u8>) -> GenesisOutcome {
        if self.id != doc {
            return GenesisOutcome::Ignored;
        }
        self.people.insert(author.principal.clone());
        let acknowledge = Command::Applied { doc: doc.to_owned(), id };
        if self.genesis.is_some() || self.phase != Phase::AwaitingGenesis {
            return GenesisOutcome::Acknowledge(acknowledge);
        }
        self.genesis = Some(bytes);
        self.phase = Phase::Verifying;
        GenesisOutcome::Verify { acknowledge, fetch: Command::FetchVersion { doc: doc.to_owned(), id: base_version } }
    }

    /// The genesis, once, with what is needed to build the replica from it:
    /// the peer id, the title and the role.
    pub fn take_genesis(&mut self) -> Option<(Vec<u8>, u64, String, Role)> {
        let genesis = self.genesis.take()?;
        Some((genesis, self.peer, self.title.clone(), self.role))
    }

    /// The document is shown: live, and the updates that waited come out in
    /// the order they arrived.
    pub fn go_live(&mut self) -> Vec<Queued> {
        self.phase = Phase::Live;
        std::mem::take(&mut self.queued)
    }

    // ------------------------------------------------------------- the live document

    /// One update of another person: held until live, else to be applied.
    pub fn receive_update(&mut self, update: Queued) -> Received {
        if self.phase == Phase::Live {
            Received::Apply(update)
        } else {
            self.queued.push(update);
            Received::Queued
        }
    }

    /// The dry run succeeded: the answer for the sidecar. `last_update` is the
    /// shell's words for the "last update" line.
    pub fn applied(&mut self, update: &Queued, last_update: String) -> Command {
        self.people.insert(update.author.principal.clone());
        self.last_update = Some(last_update);
        Command::Applied { doc: self.id.clone(), id: update.id.clone() }
    }

    /// The dry run failed: the answer for the sidecar, and a problem to show.
    pub fn rejected(&mut self, id: String, why: String) -> Command {
        self.problem = Some(Problem::Refused(why.clone()));
        Command::Rejected { doc: self.id.clone(), id, why }
    }

    /// Reduce the events that describe the document and are not the shell's
    /// to answer. `Update` and `Genesis` are returned for the shell to drive.
    pub fn on_event(&mut self, event: Event) -> Outcome {
        match event {
            Event::Genesis { doc, id, base_version, author, bytes } => match self.genesis(&doc, id, base_version, &author, bytes) {
                GenesisOutcome::Ignored => Outcome::Unchanged,
                other => Outcome::Genesis(other),
            },
            Event::Update { doc, id, author, bytes, .. } if self.id == doc => Outcome::Update(Queued { id, author, bytes }),
            Event::Heads { doc, heads, conflict } if self.id == doc => {
                self.people.extend(heads.iter().map(|h| h.author.principal.clone()));
                self.heads = heads;
                self.conflict = conflict;
                Outcome::HeadsChanged
            }
            Event::Dropped { reason, .. } => {
                self.problem = Some(Problem::Refused(reason));
                Outcome::ProblemChanged
            }
            Event::Gap { author, expected, found, .. } => {
                self.problem = Some(Problem::Gap { author, expected, found });
                Outcome::ProblemChanged
            }
            _ => Outcome::Unchanged,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn author(p: &str) -> Author {
        Author { principal: p.to_owned(), device: "d".to_owned() }
    }

    fn head(id: &str, p: &str) -> HeadInfo {
        HeadInfo { id: id.to_owned(), author: author(p), ts_ms: 0, message: None, covers: None, mine: false, covered: false }
    }

    fn joiner() -> DocSession {
        DocSession::joined("doc".into(), "T".into(), "inv".into(), Role::Editor, "me".into(), 7)
    }

    fn update(id: &str, n: u8) -> Queued {
        Queued { id: id.to_owned(), author: author("bob"), bytes: vec![n] }
    }

    #[test]
    fn join_walks_the_phases_in_order() {
        let mut s = joiner();
        assert_eq!(s.phase(), Phase::AwaitingGenesis);
        let out = s.genesis("doc", "g1".into(), "v0".into(), &author("alice"), vec![1, 2]);
        assert_eq!(
            out,
            GenesisOutcome::Verify {
                acknowledge: Command::Applied { doc: "doc".into(), id: "g1".into() },
                fetch: Command::FetchVersion { doc: "doc".into(), id: "v0".into() },
            }
        );
        assert_eq!(s.phase(), Phase::Verifying);
        assert!(s.people().contains("alice"));
        assert_eq!(s.take_genesis(), Some((vec![1, 2], 7, "T".to_owned(), Role::Editor)));
        assert_eq!(s.take_genesis(), None);
        assert!(s.go_live().is_empty());
        assert_eq!(s.phase(), Phase::Live);
    }

    #[test]
    fn a_second_genesis_is_acknowledged_and_changes_nothing() {
        let mut s = joiner();
        s.genesis("doc", "g1".into(), "v0".into(), &author("alice"), vec![1]);
        let again = s.genesis("doc", "g2".into(), "v0".into(), &author("alice"), vec![9]);
        assert_eq!(again, GenesisOutcome::Acknowledge(Command::Applied { doc: "doc".into(), id: "g2".into() }));
        assert_eq!(s.take_genesis().map(|g| g.0), Some(vec![1]));
    }

    #[test]
    fn a_genesis_for_another_document_is_ignored() {
        let mut s = joiner();
        assert_eq!(s.genesis("other", "g".into(), "v0".into(), &author("alice"), vec![1]), GenesisOutcome::Ignored);
        assert_eq!(s.phase(), Phase::AwaitingGenesis);
    }

    #[test]
    fn updates_wait_until_live_and_come_out_in_order() {
        let mut s = joiner();
        assert_eq!(s.receive_update(update("u1", 1)), Received::Queued);
        s.genesis("doc", "g".into(), "v0".into(), &author("alice"), vec![]);
        assert_eq!(s.receive_update(update("u2", 2)), Received::Queued);
        let queued = s.go_live();
        assert_eq!(queued.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), ["u1", "u2"]);
        assert_eq!(s.receive_update(update("u3", 3)), Received::Apply(update("u3", 3)));
    }

    #[test]
    fn applied_acknowledges_and_records_the_author() {
        let mut s = joiner();
        s.go_live();
        let u = update("u1", 1);
        assert_eq!(s.applied(&u, "now".into()), Command::Applied { doc: "doc".into(), id: "u1".into() });
        assert!(s.people().contains("bob"));
        assert_eq!(s.last_update(), Some("now"));
    }

    #[test]
    fn rejected_answers_and_keeps_the_problem() {
        let mut s = joiner();
        s.go_live();
        let cmd = s.rejected("u1".into(), "bad".into());
        assert_eq!(cmd, Command::Rejected { doc: "doc".into(), id: "u1".into(), why: "bad".into() });
        assert_eq!(s.problem(), Some(&Problem::Refused("bad".into())));
    }

    #[test]
    fn a_sharers_deltas_wait_in_the_outbox_and_go_out_in_order() {
        let mut s = DocSession::sharing("T".into(), "me".into(), 1);
        assert!(!s.has_id());
        assert_eq!(s.publish(vec![1]), Publish::Held);
        assert_eq!(s.publish(vec![2]), Publish::Held);
        let sent = s.shared("doc".into(), "inv".into());
        assert_eq!(
            sent,
            vec![Command::PublishUpdate { doc: "doc".into(), bytes: vec![1] }, Command::PublishUpdate { doc: "doc".into(), bytes: vec![2] }]
        );
        assert!(s.is_live() && s.has_id());
        assert_eq!(s.invite(), "inv");
        assert_eq!(s.publish(vec![3]), Publish::Send(Command::PublishUpdate { doc: "doc".into(), bytes: vec![3] }));
        assert!(s.shared("doc".into(), "inv".into()).is_empty());
    }

    #[test]
    fn a_viewer_publishes_nothing() {
        let mut s = DocSession::joined("doc".into(), "T".into(), "i".into(), Role::Viewer, "me".into(), 1);
        s.go_live();
        assert_eq!(s.publish(vec![1]), Publish::ReadOnly);
        assert!(!s.can_publish());
    }

    #[test]
    fn heads_reduce_into_people_heads_and_conflict() {
        let mut s = joiner();
        let out = s.on_event(Event::Heads { doc: "doc".into(), heads: vec![head("h1", "carol"), head("h2", "dave")], conflict: true });
        assert_eq!(out, Outcome::HeadsChanged);
        assert!(s.conflict());
        assert_eq!(s.heads().len(), 2);
        assert!(s.people().contains("carol") && s.people().contains("dave") && s.people().contains("me"));
        let out = s.on_event(Event::Heads { doc: "doc".into(), heads: vec![head("h3", "carol")], conflict: false });
        assert_eq!(out, Outcome::HeadsChanged);
        assert!(!s.conflict());
        assert_eq!(s.heads().len(), 1);
        // Another document's heads change nothing.
        assert_eq!(s.on_event(Event::Heads { doc: "x".into(), heads: vec![], conflict: true }), Outcome::Unchanged);
        assert!(!s.conflict());
    }

    #[test]
    fn dropped_and_gap_set_a_typed_problem() {
        let mut s = joiner();
        let out = s.on_event(Event::Gap { doc: "doc".into(), author: author("bob"), expected: 2, found: 4 });
        assert_eq!(out, Outcome::ProblemChanged);
        assert_eq!(s.problem(), Some(&Problem::Gap { author: author("bob"), expected: 2, found: 4 }));
    }

    #[test]
    fn an_update_event_for_this_document_is_handed_to_the_shell() {
        let mut s = joiner();
        let ev = Event::Update { doc: "doc".into(), id: "u".into(), author: author("bob"), ts_ms: 0, bytes: vec![5] };
        assert_eq!(s.on_event(ev), Outcome::Update(update("u", 5)));
    }
}
