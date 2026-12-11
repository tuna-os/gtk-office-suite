//! Printed page headers and footers in Excel's `&`-code form (#2901).
//!
//! An xlsx `<oddHeader>`/`<oddFooter>` is one string: `&L`, `&C` and `&R`
//! start its left, centre and right sections (text before any of them is
//! the centre's), `&P`, `&N`, `&D`, `&T`, `&A`, `&F` and `&Z` are fields,
//! `&&` is an ampersand, and the rest set the font (`&"Arial,Bold"`, a size
//! `&10`, `&B`, `&I`, `&U`, `&E`, `&S`, `&X`, `&Y`, a colour `&KRRGGBB`) or
//! place a picture (`&G`). Tables keeps the string as the file has it and
//! reads its sections and fields here to print them; the font codes are
//! dropped from the printed text.

/// A value a header or footer fills in when it is printed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// `&P`: this page's number.
    Page,
    /// `&N`: how many pages print.
    Pages,
    /// `&D`: the date printed.
    Date,
    /// `&T`: the time printed.
    Time,
    /// `&A`: the sheet's name.
    SheetName,
    /// `&F`: the workbook's file name.
    FileName,
    /// `&Z`: the workbook's folder.
    FilePath,
}

/// A run of a section: literal text, or a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Field(Field),
}

/// A header or footer's three sections, each as its pieces in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sections {
    pub left: Vec<Piece>,
    pub center: Vec<Piece>,
    pub right: Vec<Piece>,
}

impl Sections {
    pub fn is_empty(&self) -> bool {
        [&self.left, &self.center, &self.right].iter().all(|s| s.is_empty())
    }
}

/// The sections and fields of an Excel header or footer string.
pub fn parse(code: &str) -> Sections {
    let mut out = Sections::default();
    let mut current = &mut out.center;
    let mut text = String::new();
    let flush = |text: &mut String, section: &mut Vec<Piece>| {
        if !text.is_empty() {
            section.push(Piece::Text(std::mem::take(text)));
        }
    };
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            text.push(c);
            continue;
        }
        let Some(code) = chars.next() else {
            break;
        };
        let field = match code {
            '&' => {
                text.push('&');
                continue;
            }
            'L' | 'C' | 'R' => {
                flush(&mut text, current);
                current = match code {
                    'L' => &mut out.left,
                    'C' => &mut out.center,
                    _ => &mut out.right,
                };
                continue;
            }
            'P' => Field::Page,
            'N' => Field::Pages,
            'D' => Field::Date,
            'T' => Field::Time,
            'A' => Field::SheetName,
            'F' => Field::FileName,
            'Z' => Field::FilePath,
            // A font: `&"Name,Style"`, up to the closing quote.
            '"' => {
                for f in chars.by_ref() {
                    if f == '"' {
                        break;
                    }
                }
                continue;
            }
            // A colour: `&KRRGGBB`, or a theme colour `&KTTSNNN`.
            'K' => {
                for _ in 0..6 {
                    chars.next();
                }
                continue;
            }
            // A size: `&10`.
            d if d.is_ascii_digit() => {
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    chars.next();
                }
                continue;
            }
            // Bold, italic, underline, double underline, strikethrough,
            // superscript, subscript, a picture, or a code Tables doesn't
            // know: nothing to print.
            _ => continue,
        };
        // `&P+1` / `&P-1` offset the page number; the offset is dropped.
        if field == Field::Page && chars.peek().is_some_and(|c| *c == '+' || *c == '-') {
            let mut probe = chars.clone();
            probe.next();
            if probe.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    chars.next();
                }
            }
        }
        flush(&mut text, current);
        current.push(Piece::Field(field));
    }
    flush(&mut text, current);
    out
}

/// What the fields that don't depend on the page stand for when a sheet
/// prints.
#[derive(Clone, Debug, Default)]
pub struct PrintContext {
    pub sheet_name: String,
    pub file_name: String,
    pub file_path: String,
    pub date: String,
    pub time: String,
}

impl PrintContext {
    /// The context for printing `sheet_name` now, the date and time in the
    /// form Calc prints them in an English locale.
    pub fn now(sheet_name: &str) -> PrintContext {
        let now = jiff::Zoned::now();
        PrintContext {
            sheet_name: sheet_name.to_string(),
            date: now.strftime("%d/%m/%Y").to_string(),
            time: now.strftime("%H:%M:%S").to_string(),
            ..PrintContext::default()
        }
    }
}

/// A Typst string literal holding `s`.
fn typst_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A section as Typst content: text as string literals (so no markup in
/// it applies), page fields from the page counter.
fn typst_section(pieces: &[Piece], ctx: &PrintContext) -> String {
    let parts: Vec<String> = pieces
        .iter()
        .map(|p| match p {
            Piece::Text(t) => format!("#{}", typst_str(t)),
            Piece::Field(Field::Page) => "#context counter(page).display()".into(),
            Piece::Field(Field::Pages) => "#context counter(page).final().first()".into(),
            Piece::Field(Field::Date) => format!("#{}", typst_str(&ctx.date)),
            Piece::Field(Field::Time) => format!("#{}", typst_str(&ctx.time)),
            Piece::Field(Field::SheetName) => format!("#{}", typst_str(&ctx.sheet_name)),
            Piece::Field(Field::FileName) => format!("#{}", typst_str(&ctx.file_name)),
            Piece::Field(Field::FilePath) => format!("#{}", typst_str(&ctx.file_path)),
        })
        .collect();
    format!("[{}]", parts.join(""))
}

/// The Typst for a header or footer: its three sections across the page
/// in 10 pt, as Calc prints a header with no size of its own. `None` when
/// the code prints nothing.
pub fn to_typst(code: &str, ctx: &PrintContext) -> Option<String> {
    let s = parse(code);
    if s.is_empty() {
        return None;
    }
    Some(format!(
        "{{ set text(size: 10pt); grid(columns: (1fr, 1fr, 1fr), align(left, {}), align(center, {}), align(right, {})) }}",
        typst_section(&s.left, ctx),
        typst_section(&s.center, ctx),
        typst_section(&s.right, ctx),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Piece {
        Piece::Text(s.into())
    }

    /// The EWCO claim form's footer: a date at the left, the sheet's name
    /// in the middle, and "Page n of N" at the right, each in Verdana 10.
    #[test]
    fn sections_and_fields_read_with_the_font_codes_dropped() {
        let s = parse(r#"&L&"Verdana,Regular"&10&D&C&"Verdana,Regular"&10&A&R&"Verdana,Regular"&10EWCO Claim Form - Page &P of &N"#);
        assert_eq!(s.left, [Piece::Field(Field::Date)]);
        assert_eq!(s.center, [Piece::Field(Field::SheetName)]);
        assert_eq!(
            s.right,
            [text("EWCO Claim Form - Page "), Piece::Field(Field::Page), text(" of "), Piece::Field(Field::Pages)]
        );
    }

    #[test]
    fn text_before_any_section_is_the_centres_and_codes_are_not_text() {
        let s = parse("Q&&A &B&Isummary&KFF0000 page &P+1&R&14&U&G&F");
        assert!(s.left.is_empty());
        assert_eq!(s.center, [text("Q&A summary page "), Piece::Field(Field::Page)]);
        assert_eq!(s.right, [Piece::Field(Field::FileName)]);
        assert!(parse("").is_empty());
        assert!(parse("&L&C&R").is_empty());
        assert_eq!(parse("&P+x").center, [Piece::Field(Field::Page), text("+x")], "a + not followed by a number is text");
        assert_eq!(parse("trailing &").center, [text("trailing ")]);
    }

    /// Text goes to Typst as string literals, so a `*` or `#` in a footer
    /// prints as itself; the page fields come from Typst's page counter.
    #[test]
    fn the_typst_quotes_text_and_counts_pages() {
        let ctx = PrintContext { sheet_name: "Q\"1\"".into(), date: "11/12/2026".into(), ..PrintContext::default() };
        let t = to_typst("&L&D&C*draft* #1&RPage &P of &N", &ctx).unwrap();
        assert!(t.contains(r##"align(left, [#"11/12/2026"])"##), "{t}");
        assert!(t.contains(r##"align(center, [#"*draft* #1"])"##), "{t}");
        assert!(t.contains(r##"align(right, [#"Page "#context counter(page).display()#" of "#context counter(page).final().first()])"##), "{t}");
        assert!(to_typst("&A", &ctx).unwrap().contains(r##"[#"Q\"1\""]"##));
        assert_eq!(to_typst("&\"Arial\"&12", &ctx), None);
    }
}
