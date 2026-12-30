//! Custom emoji in a sent message: each `:shortcode:` of a pack becomes an
//! inline image (MSC2545) in the formatted body, while the plain body keeps
//! the text as its fallback.

use std::{collections::HashMap, fmt::Write};

use ruma::OwnedMxcUri;

use crate::image_pack::OfferedPack;

/// Whether `text` could contain a `:shortcode:`, so the packs need to be read.
pub fn may_contain_shortcode(text: &str) -> bool {
    let parts: Vec<_> = text.split(':').collect();
    parts.len() > 2
        && parts[1..parts.len() - 1]
            .iter()
            .any(|part| !part.is_empty())
}

/// Escape `text` for HTML, in text or in a quoted attribute value.
pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Escape typed `text` to be HTML, keeping its line breaks.
pub fn escape_text(text: &str) -> String {
    escape_html(text)
        .replace("\r\n", "<br>")
        .replace('\n', "<br>")
}

/// Give the emoji of `packs` the shortcodes to type them with: each one stands
/// for its own image, and is left as typed by Markdown.
///
/// A name that needs no change goes to the first pack that has it. The other
/// images are renamed, with a number if the name is taken.
pub(crate) fn name_emoji(packs: &mut [OfferedPack]) {
    let mut taken = HashMap::new();
    for image in packs.iter().flat_map(|pack| &pack.images) {
        if typable_shortcode(&image.shortcode) == image.shortcode {
            taken
                .entry(image.shortcode.clone())
                .or_insert_with(|| image.url.clone());
        }
    }

    for image in packs.iter_mut().flat_map(|pack| &mut pack.images) {
        let base = typable_shortcode(&image.shortcode);
        let mut name = base.clone();
        let mut number = 1;
        while taken.get(&name).is_some_and(|url| *url != image.url) {
            number += 1;
            name = format!("{base}-{number}");
        }
        taken.insert(name.clone(), image.url.clone());
        image.shortcode = name;
    }
}

/// `name` without what would keep it from being found in a message: whitespace,
/// colons, and Markdown or HTML syntax.
///
/// Letters, digits, `+` and `-` are kept. An `_` only stays between letters or
/// digits, where it is not emphasis.
fn typable_shortcode(name: &str) -> String {
    let mut shortcode = String::with_capacity(name.len());
    let mut separated = false;
    for c in name.chars() {
        if c.is_alphanumeric() || c == '+' || c == '-' {
            if separated && c.is_alphanumeric() && shortcode.ends_with(char::is_alphanumeric) {
                shortcode.push('_');
            }
            separated = false;
            shortcode.push(c);
        } else {
            separated = true;
        }
    }

    // `:-:` would be the syntax of a table.
    if shortcode.contains(char::is_alphanumeric) {
        shortcode
    } else {
        "emoji".to_owned()
    }
}

/// The formatted body of a message with custom emoji.
///
/// `html` is the formatted body that the message has without them, if any,
/// else it is made from the typed `text`. The `packs` are those of
/// [`offered_packs`](crate::image_pack::offered_packs), whose shortcodes it has
/// made typable and unique.
///
/// Shortcodes in code, in tags, in addresses and in mentions are left as they
/// are.
///
/// Returns `None` if there is no custom emoji to insert, so the message is to
/// be left as it is.
pub fn insert_custom_emoji(
    html: Option<&str>,
    text: &str,
    packs: &[OfferedPack],
) -> Option<String> {
    let mut emoji = HashMap::new();
    for image in packs.iter().flat_map(|pack| &pack.images) {
        emoji.entry(image.shortcode.as_str()).or_insert(&image.url);
    }

    let escaped;
    let mut rest = if let Some(html) = html {
        html
    } else {
        escaped = escape_text(text);
        &escaped
    };

    let mut result = String::with_capacity(rest.len());
    let mut code_depth = 0_usize;
    let mut in_mention = false;
    let mut replaced = false;

    while !rest.is_empty() {
        if let Some(len) = tag_len(rest) {
            let (tag, after) = rest.split_at(len);
            let closing = tag.starts_with("</");
            let name = tag
                .trim_start_matches(['<', '/'])
                .split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            match name.as_str() {
                "code" | "pre" if closing => code_depth = code_depth.saturating_sub(1),
                "code" | "pre" => code_depth += 1,
                "a" => {
                    in_mention = !closing
                        && (tag.contains("href=\"https://matrix.to/")
                            || tag.contains("href=\"matrix:"));
                }
                _ => {}
            }
            result.push_str(tag);
            rest = after;
            continue;
        }

        // Text up to the next `<`, which may be one that opens no tag.
        let len = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| *c == '<')
            .map_or(rest.len(), |(i, _)| i);
        let (segment, after) = rest.split_at(len);
        rest = after;

        if code_depth > 0 || in_mention {
            result.push_str(segment);
            continue;
        }
        for word in segment.split_inclusive(char::is_whitespace) {
            // An address is not to be changed.
            if word.contains("://") {
                result.push_str(word);
            } else {
                replaced |= replace_in_word(&mut result, word, &emoji);
            }
        }
    }

    replaced.then_some(result)
}

/// The length of the tag or comment at the start of `html`, if there is one.
fn tag_len(html: &str) -> Option<usize> {
    let inner = html.strip_prefix('<')?;
    if let Some(comment) = inner.strip_prefix("!--") {
        return Some(comment.find("-->").map_or(html.len(), |end| end + 7));
    }
    if !inner.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!') {
        return None;
    }

    // A `>` in a quoted attribute value doesn't end the tag.
    let mut quote = None;
    let mut previous = '<';
    for (i, c) in html.char_indices().skip(1) {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() {
            if c == '>' {
                return Some(i + 1);
            }
            if previous == '=' && (c == '"' || c == '\'') {
                quote = Some(c);
            }
        }
        if !c.is_whitespace() {
            previous = c;
        }
    }
    Some(html.len())
}

/// Append `word` to `result`, with its known shortcodes replaced by images.
///
/// Returns whether there was one.
fn replace_in_word(result: &mut String, word: &str, emoji: &HashMap<&str, &OwnedMxcUri>) -> bool {
    let mut rest = word;
    let mut replaced = false;

    while let Some((before, after)) = rest.split_once(':') {
        let Some((name, following)) = after.split_once(':') else {
            break;
        };

        if let Some(url) = emoji.get(name) {
            let url = escape_html(url.as_str());
            let shortcode = escape_html(name);
            result.push_str(before);
            let _ = write!(
                result,
                "<img data-mx-emoticon src=\"{url}\" alt=\":{shortcode}:\" \
                 title=\":{shortcode}:\" height=\"32\">"
            );
            rest = following;
            replaced = true;
        } else {
            // The second colon may open the next shortcode.
            let end = before.len() + 1 + name.len();
            result.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }

    result.push_str(rest);
    replaced
}

#[cfg(test)]
mod tests {
    use ruma::events::room::{image_pack::PackUsage, message::FormattedBody};
    use serde_json::json;

    use super::*;
    use crate::image_pack::{ROOM_PACK_TYPES, RoomPackEvent, offered_packs};

    /// A pack event of a room, with the given images.
    fn room_pack(images: &serde_json::Value) -> RoomPackEvent {
        RoomPackEvent {
            room_id: "!here:example.org".try_into().unwrap(),
            event_type: ROOM_PACK_TYPES[0].to_owned(),
            state_key: String::new(),
            content: json!({ "images": images }),
        }
    }

    fn packs() -> Vec<OfferedPack> {
        let user = json!({ "images": {
            "cat": { "url": "mxc://example.org/cat" },
        }});
        let room = room_pack(&json!({
            "cat": { "url": "mxc://example.org/other-cat" },
            "dog": { "url": "mxc://example.org/dog" },
        }));
        offered_packs(&PackUsage::Emoticon, Some(&user), vec![room], vec![])
    }

    fn img(url: &str, shortcode: &str) -> String {
        format!(
            "<img data-mx-emoticon src=\"mxc://example.org/{url}\" alt=\":{shortcode}:\" \
             title=\":{shortcode}:\" height=\"32\">"
        )
    }

    /// Insert into what Markdown makes of `text`, as the composer does.
    fn markdown(text: &str) -> Option<String> {
        let html = FormattedBody::markdown(text).map(|f| f.body);
        insert_custom_emoji(html.as_deref(), text, &packs())
    }

    fn plain(text: &str) -> Option<String> {
        insert_custom_emoji(None, text, &packs())
    }

    /// Every offered emoji is sent as its own image, however it is named.
    #[test]
    fn each_offered_emoji_is_sent_as_itself() {
        let names = [
            "cat",
            "_cat_",
            "__b__",
            "a*b*c",
            "~~x~~",
            "`y`",
            "<b>",
            "a\\_b",
            "-_d_-",
            "e_-_f",
            "my cat",
            "a:b",
            "no\u{a0}break",
            "a&b",
            "q\"<",
            "h~i",
            "://",
            "+1",
            "-1",
            "-",
            "",
            "party_cat",
            "cat-2",
        ];
        let images: serde_json::Map<_, _> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let url = format!("mxc://example.org/{i}");
                ((*name).to_owned(), json!({ "url": url }))
            })
            .collect();
        let user = json!({ "images": images });
        // The room's pack has the same names, for other images.
        let room = room_pack(&json!({
            "cat": { "url": "mxc://example.org/room-cat" },
            "my cat": { "url": "mxc://example.org/room-my-cat" },
        }));
        let packs = offered_packs(&PackUsage::Emoticon, Some(&user), vec![room], vec![]);

        let offered: Vec<_> = packs.iter().flat_map(|pack| &pack.images).collect();
        assert_eq!(offered.len(), names.len() + 2);
        for image in &offered {
            let emoji = format!(":{}:", image.shortcode);
            let src = format!("src=\"{}\"", image.url);
            // Alone, and repeated in other text.
            for (text, count) in [(emoji.clone(), 1), (format!("{emoji} x {emoji}"), 2)] {
                let html = FormattedBody::markdown(&text).map(|f| f.body);
                for source in [html.as_deref(), None] {
                    let sent = insert_custom_emoji(source, &text, &packs);
                    let sent = sent.unwrap_or_else(|| panic!("{text} is not sent"));
                    assert_eq!(sent.matches(&src).count(), count, "{text}: {sent}");
                }
            }
        }
    }

    #[test]
    fn names_emoji_so_that_they_can_be_typed() {
        let user = json!({ "images": {
            "_cat_": { "url": "mxc://example.org/1" },
            "cat": { "url": "mxc://example.org/2" },
            "my cat": { "url": "mxc://example.org/3" },
            "party_cat": { "url": "mxc://example.org/4" },
        }});
        let packs = offered_packs(&PackUsage::Emoticon, Some(&user), vec![], vec![]);
        let shortcodes: Vec<_> = packs[0].images.iter().map(|i| &i.shortcode).collect();
        // A name that needs no change is not taken by one that does.
        assert_eq!(shortcodes, ["cat-2", "cat", "my_cat", "party_cat"]);
    }

    #[test]
    fn detects_possible_shortcodes() {
        assert!(may_contain_shortcode("hi :cat:"));
        assert!(may_contain_shortcode("a::b:c"));
        for text in ["", "cat", "at 10:30", "::"] {
            assert!(!may_contain_shortcode(text), "{text}");
        }
    }

    #[test]
    fn replaces_known_shortcodes() {
        let cat = img("cat", "cat");
        let dog = img("dog", "dog");
        assert_eq!(plain("a :cat::dog: b"), Some(format!("a {cat}{dog} b")));
        assert_eq!(plain(":no:cat:"), Some(format!(":no{cat}")));
        assert_eq!(
            markdown("**hi** :cat:"),
            Some(format!("<strong>hi</strong> {cat}"))
        );
        assert_eq!(markdown(":cat:"), Some(cat));
    }

    #[test]
    fn leaves_unknown_shortcodes() {
        assert_eq!(plain(":nope: at 10:30"), None);
        assert_eq!(markdown("**:nope:**"), None);
    }

    #[test]
    fn escapes() {
        let cat = img("cat", "cat");
        assert_eq!(
            plain("<b>\"x\" & y</b>\n:cat:"),
            Some(format!("&lt;b&gt;&quot;x&quot; &amp; y&lt;/b&gt;<br>{cat}"))
        );
        assert_eq!(markdown("*x* :cat:"), Some(format!("<em>x</em> {cat}")));

        // Packs drop such a URL, but it must not end the attribute.
        let mut packs = packs();
        packs[0].images[0].url = "mxc://example.org/a\"&<".into();
        assert_eq!(
            insert_custom_emoji(None, ":cat:", &packs),
            Some(img("a&quot;&amp;&lt;", "cat"))
        );
    }

    #[test]
    fn skips_code_attributes_and_link_targets() {
        for text in [
            "`:cat:`",
            "```\n:cat:\n```",
            "    :cat:",
            "[x](https://example.org/:cat:)",
            "<https://example.org/:cat:>",
            "see https://example.org/:cat:",
            "<span title=\"> :cat:\">x</span>",
            "<!-- > :cat: -->**x**",
            "[:cat:](https://matrix.to/#/@cat:example.org)",
        ] {
            assert_eq!(markdown(text), None, "{text}");
        }
        assert_eq!(
            markdown("`:cat:` :cat:"),
            Some(format!("<code>:cat:</code> {}", img("cat", "cat")))
        );
    }

    #[test]
    fn keeps_mention_links_without_markdown() {
        let link = "<a href=\"https://matrix.to/#/@cat:example.org\">A &amp; B</a>";
        assert_eq!(
            insert_custom_emoji(Some(&format!("{link} :cat:")), "A & B :cat:", &packs()),
            Some(format!("{link} {}", img("cat", "cat")))
        );
        assert_eq!(escape_text("A & <B>\r\n'"), "A &amp; &lt;B&gt;<br>&#39;");
    }
}
