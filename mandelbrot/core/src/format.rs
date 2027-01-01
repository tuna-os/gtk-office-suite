//! Matrix formatted messages as plain data: blocks of text with styled ranges,
//! for any toolkit to draw. The HTML is sanitized as the specification says
//! before it is read, and what isn't understood keeps its text.

use ruma_html::{Html, NodeRef, SanitizerConfig};

/// A message's text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rich {
    pub blocks: Vec<Block>,
}

/// A paragraph, quote or piece of code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    pub text: String,
    /// Styled byte ranges of `text`.
    pub marks: Vec<Mark>,
}

/// What a block is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlockKind {
    #[default]
    Paragraph,
    Heading,
    Quote,
    Code,
}

/// A style over a byte range of a block's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub start: usize,
    pub end: usize,
    pub style: MarkStyle,
}

/// How a range looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkStyle {
    Bold,
    Italic,
    Code,
    Strike,
    Underline,
    /// A link to an `http`, `https`, `mailto` or `matrix` address.
    Link(String),
}

impl Rich {
    /// Text with no formatting; web addresses in it become links.
    pub fn plain(text: &str) -> Self {
        let mut block = Block {
            text: text.to_owned(),
            ..Default::default()
        };
        block.linkify();
        Self {
            blocks: vec![block],
        }
    }

    /// The text of a formatted message.
    pub fn html(html: &str) -> Self {
        let html = Html::parse(html);
        // As `Html::sanitize`, but what scripts and styles hold isn't text.
        html.sanitize_with(
            &SanitizerConfig::compat()
                .remove_reply_fallback()
                .remove_elements(["script", "style"]),
        );
        let mut writer = Writer::default();
        for node in html.children() {
            writer.node(&node);
        }
        writer.end_block();
        let mut blocks = writer.blocks;
        for block in &mut blocks {
            block.linkify();
        }
        Self { blocks }
    }

    /// The text alone, a line for each block.
    pub fn text(&self) -> String {
        let lines: Vec<&str> = self.blocks.iter().map(|b| b.text.as_str()).collect();
        lines.join("\n")
    }
}

impl Block {
    /// Marks bare web addresses that aren't already links or in code.
    fn linkify(&mut self) {
        if self.kind == BlockKind::Code {
            return;
        }
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(at) = self.text[from..].find("http") {
            let start = from + at;
            let rest = &self.text[start..];
            let length = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
                .unwrap_or(rest.len());
            let address = rest[..length].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
            let end = start + address.len();
            let web = ["http://", "https://"]
                .iter()
                .any(|scheme| address.len() > scheme.len() && address.starts_with(scheme));
            let taken = self.marks.iter().any(|m| {
                matches!(m.style, MarkStyle::Link(_) | MarkStyle::Code)
                    && m.start < end
                    && start < m.end
            });
            if web && !taken {
                found.push(Mark {
                    start,
                    end,
                    style: MarkStyle::Link(address.to_owned()),
                });
            }
            from = start + length.max(1);
        }
        self.marks.extend(found);
    }
}

/// Whether an address is safe to hand to the system to open.
fn openable(address: &str) -> bool {
    ["http://", "https://", "mailto:", "matrix:"]
        .iter()
        .any(|scheme| address.starts_with(scheme))
}

#[derive(Default)]
struct Writer {
    blocks: Vec<Block>,
    block: Block,
    quote: usize,
    /// The next number of each list being read, or none for bullets.
    lists: Vec<Option<u64>>,
    pre: bool,
}

impl Writer {
    fn node(&mut self, node: &NodeRef) {
        if let Some(text) = node.as_text() {
            self.text(&text.borrow());
            return;
        }
        let Some(element) = node.as_element() else {
            return;
        };
        let name: &str = &element.name.local;
        let attribute = |wanted: &str| {
            element
                .attrs
                .borrow()
                .iter()
                .find(|a| &*a.name.local == wanted)
                .map(|a| a.value.to_string())
        };
        let style = match name {
            "b" | "strong" => Some(MarkStyle::Bold),
            "i" | "em" => Some(MarkStyle::Italic),
            "s" | "del" | "strike" => Some(MarkStyle::Strike),
            "u" | "ins" => Some(MarkStyle::Underline),
            "code" if !self.pre => Some(MarkStyle::Code),
            "a" => attribute("href")
                .filter(|h| openable(h))
                .map(MarkStyle::Link),
            _ => None,
        };
        match name {
            "br" => self.push("\n"),
            "img" => {
                if let Some(alt) = attribute("alt").or_else(|| attribute("title")) {
                    self.push(&alt);
                }
            }
            "span" if attribute("data-mx-spoiler").is_some() => {
                // Not shown, and not there to be copied or read out either.
                match attribute("data-mx-spoiler").filter(|r| !r.is_empty()) {
                    Some(reason) => self.push(&format!("[Spoiler: {reason}]")),
                    None => self.push("[Spoiler]"),
                }
            }
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "tr" | "details"
            | "summary" | "hr" => {
                self.end_block();
                if name.len() == 2 && name.starts_with('h') && name != "hr" {
                    self.block.kind = BlockKind::Heading;
                }
                self.children(node);
                self.end_block();
            }
            "blockquote" => {
                self.end_block();
                self.quote += 1;
                self.children(node);
                self.end_block();
                self.quote -= 1;
            }
            "pre" => {
                self.end_block();
                self.pre = true;
                self.block.kind = BlockKind::Code;
                self.children(node);
                self.end_block();
                self.pre = false;
            }
            "ul" | "ol" => {
                self.end_block();
                let first = attribute("start").and_then(|s| s.parse().ok()).unwrap_or(1);
                self.lists.push((name == "ol").then_some(first));
                self.children(node);
                self.lists.pop();
                self.end_block();
            }
            "li" => {
                self.end_block();
                let indent = "    ".repeat(self.lists.len().saturating_sub(1));
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{number}. ");
                        *number = number.saturating_add(1);
                        marker
                    }
                    _ => "• ".to_owned(),
                };
                self.push(&indent);
                self.push(&marker);
                self.children(node);
                self.end_block();
            }
            "td" | "th" => {
                if !self.block.text.is_empty() {
                    self.push("  ");
                }
                self.children(node);
            }
            _ => {
                let start = self.block.text.len();
                let blocks = self.blocks.len();
                self.children(node);
                let end = self.block.text.len();
                if let Some(style) = style
                    && blocks == self.blocks.len()
                    && end > start
                {
                    self.block.marks.push(Mark { start, end, style });
                }
            }
        }
    }

    fn children(&mut self, node: &NodeRef) {
        for child in node.children() {
            self.node(&child);
        }
    }

    fn text(&mut self, text: &str) {
        if self.pre {
            self.push(text);
            return;
        }
        // As a browser does, a run of white space is one space.
        let mut space = self.block.text.is_empty() || self.block.text.ends_with([' ', '\n']);
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                if !space {
                    self.block.text.push(' ');
                    space = true;
                }
            } else {
                self.block.text.push(c);
                space = false;
            }
        }
    }

    fn push(&mut self, text: &str) {
        self.block.text.push_str(text);
    }

    fn end_block(&mut self) {
        let mut block = std::mem::take(&mut self.block);
        let length = block.text.trim_end().len();
        block.text.truncate(length);
        block.marks.retain_mut(|m| {
            m.end = m.end.min(length);
            m.start < m.end
        });
        if self.quote > 0 && block.kind != BlockKind::Code {
            block.kind = BlockKind::Quote;
        }
        if !block.text.is_empty() {
            self.blocks.push(block);
        }
        if self.pre {
            self.block.kind = BlockKind::Code;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(block: &Block) -> Vec<(&str, &MarkStyle)> {
        block
            .marks
            .iter()
            .map(|m| (&block.text[m.start..m.end], &m.style))
            .collect()
    }

    #[test]
    fn inline_styles_become_ranges() {
        let rich = Rich::html("Bring <b>the <i>big</i></b> flask and <code>tea</code>");
        let [block] = &rich.blocks[..] else {
            panic!("{rich:?}")
        };
        assert_eq!(block.text, "Bring the big flask and tea");
        assert_eq!(
            marked(block),
            [
                ("big", &MarkStyle::Italic),
                ("the big", &MarkStyle::Bold),
                ("tea", &MarkStyle::Code),
            ]
        );
    }

    #[test]
    fn blocks_lists_quotes_and_code() {
        let rich = Rich::html(
            "<p>Plan:</p>\n<ol><li>dig</li><li>sow</li></ol>\
             <blockquote><p>if dry</p></blockquote><pre><code>a  b\nc</code></pre>",
        );
        let blocks: Vec<_> = rich
            .blocks
            .iter()
            .map(|b| (b.kind, b.text.as_str()))
            .collect();
        assert_eq!(
            blocks,
            [
                (BlockKind::Paragraph, "Plan:"),
                (BlockKind::Paragraph, "1. dig"),
                (BlockKind::Paragraph, "2. sow"),
                (BlockKind::Quote, "if dry"),
                (BlockKind::Code, "a  b\nc"),
            ]
        );
    }

    #[test]
    fn only_safe_links_are_links() {
        let rich = Rich::html(
            "<a href=\"javascript:alert(1)\">no</a> <a href=\"https://example.org/a\">yes</a>",
        );
        assert_eq!(
            marked(&rich.blocks[0]),
            [("yes", &MarkStyle::Link("https://example.org/a".into()))]
        );
        let plain = Rich::plain("See https://example.org/tides, or httpfoo and http://.");
        assert_eq!(
            marked(&plain.blocks[0]),
            [(
                "https://example.org/tides",
                &MarkStyle::Link("https://example.org/tides".into())
            )]
        );
    }

    #[test]
    fn hidden_things_stay_hidden() {
        let rich = Rich::html(
            "<mx-reply><blockquote>old words</blockquote></mx-reply>\
             <span data-mx-spoiler=\"ending\">the butler</span> <script>x()</script>ok",
        );
        assert_eq!(rich.text(), "[Spoiler: ending] ok");
    }
}
