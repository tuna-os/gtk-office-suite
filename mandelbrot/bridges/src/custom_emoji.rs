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

/// The text of a shortcode as found in HTML.
fn unescape_html(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// The formatted body of a message with custom emoji.
///
/// `html` is the formatted body that the message has without them, if any,
/// else it is made from the typed `text`. When a shortcode is in several packs,
/// the first one wins.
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
        if !image.shortcode.is_empty() {
            emoji.entry(image.shortcode.as_str()).or_insert(&image.url);
        }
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
        let shortcode = unescape_html(name);

        if let Some(url) = emoji.get(shortcode.as_str()) {
            let url = escape_html(url.as_str());
            let shortcode = escape_html(&shortcode);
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
    use crate::image_pack::offered_packs;

    fn packs() -> Vec<OfferedPack> {
        let user = json!({ "images": {
            "cat": { "url": "mxc://example.org/cat" },
            "a&b": { "url": "mxc://example.org/ab" },
            "q\"<": { "url": "mxc://example.org/q" },
        }});
        let mut packs = offered_packs(&PackUsage::Emoticon, Some(&user), vec![], vec![]);
        let other = json!({ "images": {
            "cat": { "url": "mxc://example.org/other-cat" },
            "dog": { "url": "mxc://example.org/dog" },
        }});
        packs.extend(offered_packs(
            &PackUsage::Emoticon,
            Some(&other),
            vec![],
            vec![],
        ));
        packs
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
        let ab = img("ab", "a&amp;b");
        assert_eq!(plain(":a&b:"), Some(ab.clone()));
        assert_eq!(markdown("*x* :a&b:"), Some(format!("<em>x</em> {ab}")));
        assert_eq!(plain(":q\"<:"), Some(img("q", "q&quot;&lt;")));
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
