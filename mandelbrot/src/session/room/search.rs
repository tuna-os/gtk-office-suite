//! Search in the messages of a room, in the index that the SDK keeps of them.

use std::{collections::HashSet, pin::Pin, sync::LazyLock};

use futures_util::{Stream, StreamExt};
use matrix_sdk::{Room as MatrixRoom, message_search::SearchResult};
use ruma::{
    EventId, MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedUserId,
    events::{
        AnySyncMessageLikeEvent, AnySyncTimelineEvent,
        poll::unstable_start::UnstablePollStartEventContent,
        room::message::{
            MessageFormat, MessageType, OriginalSyncRoomMessageEvent, Relation,
            RelationWithoutReplacement,
        },
    },
    html::HtmlSanitizerMode,
};
use tracing::warn;

use super::message_preview::{has_spoiler, html_has_spoiler, reply_fallback};

/// The most characters of the text of a result.
const SNIPPET_CHARS: usize = 160;

/// The most characters shown before the first word that was found.
const SNIPPET_LEAD_CHARS: usize = 40;

/// A message that was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchHit {
    /// The ID of the message, not of its latest edit.
    pub(crate) event_id: OwnedEventId,
    /// The root of the thread that contains the message, if any.
    pub(crate) thread_root_id: Option<OwnedEventId>,
    pub(crate) sender: OwnedUserId,
    pub(crate) timestamp: MilliSecondsSinceUnixEpoch,
    /// The part of the text around what was found, or `None` if the message
    /// has a spoiler.
    pub(crate) snippet: Option<String>,
}

/// The length in bytes from which the index leaves a word out.
const INDEXED_WORD_LIMIT: usize = 40;

/// The letter or digit that sorts after all the others, to end the range of
/// the words that start the same way.
static LAST_WORD_CHAR: LazyLock<char> = LazyLock::new(|| {
    (char::MIN..=char::MAX)
        .rev()
        .find(|c| c.is_alphanumeric())
        .expect("there are letters")
});

/// The words of what the user typed, as the index splits text.
///
/// Their case is left to the index, which does not lowercase like
/// [`str::to_lowercase()`].
fn words(input: &str) -> Vec<String> {
    input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// The query for the index that finds the messages with words that start with
/// each of the given words, or `None` if the index cannot have them.
///
/// A range or a quoted word is never taken for an operator.
fn index_query(words: &[String]) -> Option<String> {
    let last = *LAST_WORD_CHAR;

    let clauses = words
        .iter()
        .map(|word| {
            if word.len() >= INDEXED_WORD_LIMIT {
                None
            } else if word.len() + last.len_utf8() >= INDEXED_WORD_LIMIT {
                // The end of the range would be too long for the index.
                Some(format!("+body:\"{word}\""))
            } else {
                Some(format!("+body:[{word} TO {word}{last}]"))
            }
        })
        .collect::<Option<Vec<_>>>()?;

    Some(clauses.join(" "))
}

/// Whether the given input has something to search.
pub(crate) fn is_search_query(input: &str) -> bool {
    !words(input).is_empty()
}

/// The characters of `text`, to compare them whatever their case.
///
/// There is one for each character of the text, to keep the positions.
fn fold_case(text: &[char]) -> Vec<char> {
    text.iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect()
}

/// The part of `text` around the first word that starts with one of the
/// `words`, on a single line.
fn snippet(text: &str, words: &[String]) -> String {
    let chars: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let folded = fold_case(&chars);

    let found = words
        .iter()
        .filter_map(|word| {
            let word = fold_case(&word.chars().collect::<Vec<_>>());
            folded
                .windows(word.len().max(1))
                .enumerate()
                .find(|(position, window)| {
                    *window == word && (*position == 0 || !folded[position - 1].is_alphanumeric())
                })
                .map(|(position, _)| position)
        })
        .min()
        .unwrap_or_default();

    let start = found
        .saturating_sub(SNIPPET_LEAD_CHARS)
        .min(chars.len().saturating_sub(SNIPPET_CHARS));
    let end = chars.len().min(start + SNIPPET_CHARS);

    let mut snippet = String::new();
    if start > 0 {
        snippet.push('…');
    }
    snippet.extend(&chars[start..end]);
    if end < chars.len() {
        snippet.push('…');
    }
    snippet
}

/// How the loading of the results is going.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchStatus {
    #[default]
    Done,
    Searching,
    Failed,
}

/// What the search panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchView {
    NoQuery,
    Searching,
    Empty,
    Error,
    Results,
}

impl SearchView {
    pub(crate) fn new(has_query: bool, status: SearchStatus, has_results: bool) -> Self {
        match status {
            _ if !has_query => Self::NoQuery,
            _ if has_results => Self::Results,
            SearchStatus::Searching => Self::Searching,
            SearchStatus::Failed => Self::Error,
            SearchStatus::Done => Self::Empty,
        }
    }

    /// The name of the page of the stack for this view.
    pub(crate) fn page_name(self) -> &'static str {
        match self {
            Self::NoQuery => "no-query",
            Self::Searching => "searching",
            Self::Empty => "empty",
            Self::Error => "error",
            Self::Results => "results",
        }
    }
}

type Pages = Pin<Box<dyn Stream<Item = Result<SearchResult, String>> + Send>>;

/// The pages of results of the index for the given query.
fn pages(room: &MatrixRoom, query: &str) -> Pages {
    let pages = room
        .search_messages(query.to_owned())
        .map(|page| page.map_err(|error| error.to_string()));
    Box::pin(pages)
}

/// A search in the messages of one room, newest first.
///
/// Only the messages that were received since the app started are indexed.
pub(crate) struct MessageSearch {
    room: MatrixRoom,
    words: Vec<String>,
    /// The query for the index.
    query: String,
    pages: Pages,
    /// The number of results of the index that were read.
    read: usize,
    /// The IDs of the messages that were returned.
    returned: HashSet<OwnedEventId>,
    has_more: bool,
}

impl MessageSearch {
    /// Search what the user typed in the given room, or `None` if there is
    /// nothing to search.
    pub(crate) fn new(room: MatrixRoom, input: &str) -> Option<Self> {
        let words = words(input);
        if words.is_empty() {
            return None;
        }

        let query = index_query(&words)?;

        Some(Self {
            pages: pages(&room, &query),
            room,
            words,
            query,
            read: 0,
            returned: HashSet::new(),
            has_more: true,
        })
    }

    /// Make the next page of results fail.
    #[cfg(test)]
    pub(crate) fn fail_next_page(&mut self) {
        let failure = async { Err("failed on purpose".to_owned()) };
        self.pages = Box::pin(futures_util::stream::once(failure));
        self.has_more = true;
    }

    /// Whether there might be more results.
    pub(crate) fn has_more(&self) -> bool {
        self.has_more
    }

    /// The next results. It is only empty if there are none left.
    ///
    /// Messages that cannot be loaded, or were removed, are skipped. After an
    /// error, the next call tries again.
    ///
    /// This must run in the tokio runtime.
    pub(crate) async fn next_page(&mut self) -> Result<Vec<SearchHit>, String> {
        let mut hits = Vec::new();

        while hits.is_empty() && self.has_more {
            let Some(page) = self.pages.next().await else {
                self.has_more = false;
                break;
            };
            let page = page.inspect_err(|_| {
                // The stream ends with an error. The results that were
                // returned are skipped by the new one.
                self.pages = pages(&self.room, &self.query);
                self.read = 0;
            })?;
            self.read += page.events.len();
            self.has_more = self.read < page.total_count;

            for (_, event_id) in page.events {
                if let Some(hit) = hit(&self.room, &self.words, &event_id).await
                    && self.returned.insert(hit.event_id.clone())
                {
                    hits.push(hit);
                }
            }
        }

        Ok(hits)
    }
}

/// Load the event with the given ID.
async fn load_event(room: &MatrixRoom, event_id: &EventId) -> Option<AnySyncMessageLikeEvent> {
    let event = match room.load_or_fetch_event(event_id, None).await {
        Ok(event) => event,
        Err(error) => {
            warn!("Could not load a message that was found: {error}");
            return None;
        }
    };

    match event.raw().deserialize() {
        Ok(AnySyncTimelineEvent::MessageLike(event)) => Some(event),
        Ok(AnySyncTimelineEvent::State(_)) => None,
        Err(error) => {
            warn!("Could not read a message that was found: {error}");
            None
        }
    }
}

/// The result for the event with the given ID that the index returned.
async fn hit(room: &MatrixRoom, words: &[String], event_id: &EventId) -> Option<SearchHit> {
    match load_event(room, event_id).await? {
        AnySyncMessageLikeEvent::RoomMessage(event) => {
            let event = event.as_original()?.clone();

            // The index returns the edit of an edited message.
            if let Some(Relation::Replacement(edit)) = &event.content.relates_to {
                let original = load_event(room, &edit.event_id).await?;
                let AnySyncMessageLikeEvent::RoomMessage(original) = original else {
                    return None;
                };
                let original = original.as_original()?;
                Some(message_hit(
                    words,
                    original,
                    edit.new_content.msgtype.clone(),
                ))
            } else {
                let msgtype = event.content.msgtype.clone();
                Some(message_hit(words, &event, msgtype))
            }
        }
        AnySyncMessageLikeEvent::Sticker(event) => {
            let event = event.as_original()?;
            Some(SearchHit {
                event_id: event.event_id.clone(),
                thread_root_id: match &event.content.relates_to {
                    Some(Relation::Thread(thread)) => Some(thread.event_id.clone()),
                    _ => None,
                },
                sender: event.sender.clone(),
                timestamp: event.origin_server_ts,
                snippet: Some(snippet(&event.content.body, words)),
            })
        }
        AnySyncMessageLikeEvent::PollStart(event) => {
            let event = event.as_original()?;
            let question = &event.content.poll.question.text;
            let spoiler = question.find_html().is_some_and(html_has_spoiler);
            let text = question.find_plain()?;
            Some(SearchHit {
                event_id: event.event_id.clone(),
                thread_root_id: match &event.content.relates_to {
                    Some(Relation::Thread(thread)) => Some(thread.event_id.clone()),
                    _ => None,
                },
                sender: event.sender.clone(),
                timestamp: event.origin_server_ts,
                snippet: (!spoiler).then(|| snippet(text, words)),
            })
        }
        AnySyncMessageLikeEvent::UnstablePollStart(event) => {
            let event = event.as_original()?;
            let thread_root_id = match &event.content {
                UnstablePollStartEventContent::New(content) => match &content.relates_to {
                    Some(RelationWithoutReplacement::Thread(thread)) => {
                        Some(thread.event_id.clone())
                    }
                    _ => None,
                },
                // Edits of polls are not indexed.
                _ => None,
            };
            Some(SearchHit {
                event_id: event.event_id.clone(),
                thread_root_id,
                sender: event.sender.clone(),
                timestamp: event.origin_server_ts,
                snippet: Some(snippet(&event.content.poll_start().question.text, words)),
            })
        }
        _ => None,
    }
}

/// Whether the text or the caption of the message hides a part of itself.
fn hides_text(msgtype: &MessageType) -> bool {
    let caption = match msgtype {
        MessageType::Audio(content) => content.formatted.as_ref(),
        MessageType::File(content) => content.formatted.as_ref(),
        MessageType::Image(content) => content.formatted.as_ref(),
        MessageType::Video(content) => content.formatted.as_ref(),
        _ => return has_spoiler(msgtype),
    };

    caption.is_some_and(|caption| {
        caption.format == MessageFormat::Html && html_has_spoiler(&caption.body)
    })
}

/// The result for the given message, whose current content is `msgtype`.
fn message_hit(
    words: &[String],
    event: &OriginalSyncRoomMessageEvent,
    mut msgtype: MessageType,
) -> SearchHit {
    let relation = event.content.relates_to.as_ref();
    msgtype.sanitize(HtmlSanitizerMode::Compat, reply_fallback(relation));

    SearchHit {
        event_id: event.event_id.clone(),
        thread_root_id: match relation {
            Some(Relation::Thread(thread)) => Some(thread.event_id.clone()),
            _ => None,
        },
        sender: event.sender.clone(),
        timestamp: event.origin_server_ts,
        snippet: (!hides_text(&msgtype)).then(|| snippet(msgtype.body(), words)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_has_no_syntax_of_the_index() {
        let query = |input| index_query(&words(input));
        let last = *LAST_WORD_CHAR;

        // Would be errors, or search something else.
        assert_eq!(
            query("\"12:30\" (AND").unwrap(),
            format!("+body:[12 TO 12{last}] +body:[30 TO 30{last}] +body:[AND TO AND{last}]")
        );
        assert!(!is_search_query(" :\" *"));

        // The index does not keep very long words.
        let long = "x".repeat(INDEXED_WORD_LIMIT - 1);
        assert_eq!(query(&long), Some(format!("+body:\"{long}\"")));
        assert_eq!(query(&format!("a {long}x")), None);
    }

    #[test]
    fn the_snippet_is_around_what_was_found() {
        let found = ["needle".to_owned()];

        assert_eq!(snippet("a\nNeedle  here", &found), "a Needle here");
        // The start of a word, whatever its case.
        let text = format!("pineneedle {} Needles", "a".repeat(300));
        assert!(snippet(&text, &found).ends_with("Needles"));
        for word in ["ΟΔΟΣ", "İstanbul"] {
            let text = format!("{} {word}", "a".repeat(300));
            assert!(snippet(&text, &[word.to_owned()]).ends_with(word));
        }

        let text = format!("{} NEEDLE {}", "a".repeat(300), "b".repeat(300));
        let snippet = snippet(&text, &found);
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert!(snippet.contains("NEEDLE"));
        assert_eq!(snippet.chars().count(), SNIPPET_CHARS + 2);
    }

    #[test]
    fn view_follows_the_search() {
        let view = SearchView::new;
        let (done, searching, failed) = (
            SearchStatus::Done,
            SearchStatus::Searching,
            SearchStatus::Failed,
        );

        assert_eq!(view(false, done, false), SearchView::NoQuery);
        assert_eq!(view(true, searching, false), SearchView::Searching);
        assert_eq!(view(true, done, false), SearchView::Empty);
        assert_eq!(view(true, failed, false), SearchView::Error);
        // The results stay while more are loaded.
        assert_eq!(view(true, searching, true), SearchView::Results);
        assert_eq!(view(true, failed, true), SearchView::Results);
    }
}
