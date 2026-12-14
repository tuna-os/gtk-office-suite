// symbol_font.rs — bullets in a symbol font, as the Unicode they show.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// PowerPoint's square and diamond bullets are Wingdings characters: `§`
// is a small square, `v` a four-diamond star. Without Wingdings installed
// (and it is not free to ship) they draw as the letters themselves. The
// model keeps the font and the character, so a save writes them back as
// they came; only the drawing takes the Unicode glyph.

/// The Unicode a bullet `ch` in `font` shows, when `font` is a symbol font
/// we know: Wingdings, Wingdings 2 or Symbol. A private-use form (`U+F0A7` for `§`, as
/// some writers store it) maps as its low byte. None for any other font,
/// or a character we have no mapping for.
pub fn unicode_bullet(font: Option<&str>, ch: &str) -> Option<&'static str> {
    let font = font?.trim().to_ascii_lowercase();
    let mut chars = ch.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let code = match c as u32 {
        c @ 0xF020..=0xF0FF => c - 0xF000,
        c @ 0x20..=0xFF => c,
        _ => return None,
    };
    match font.as_str() {
        "wingdings" => wingdings(code),
        "wingdings 2" => match code {
            // As LibreOffice draws them: a very small square, a black
            // circle and a large one (the real decks' Wingdings 2 bullets).
            0x97 => Some("\u{25CF}"),
            0x98 => Some("\u{2B24}"),
            0x9F => Some("\u{2B1D}"),
            _ => None,
        },
        "symbol" => match code {
            0xB7 => Some("\u{2022}"), // bullet
            0xA8 => Some("\u{2666}"), // black diamond suit
            0xAE => Some("\u{2192}"), // rightwards arrow
            0xD8 => Some("\u{00AC}"), // not sign
            _ => None,
        },
        _ => None,
    }
}

/// The OpenSymbol character Impress draws a Wingdings bullet `ch` as.
/// Impress recodes Wingdings into OpenSymbol's private-use area
/// (LibreOffice's `aWingDingsTab`, unotools/source/misc/fontcvt.cxx), and
/// those glyphs are the size it shows: the square `§` is `U+E46F`, half as
/// wide as OpenSymbol's `U+25AA`, and the star `v` is `U+E441`, half again
/// as wide as its `U+2756`. Only the bullets `wingdings()` knows; None for
/// any other font or character.
pub fn opensymbol_bullet(font: Option<&str>, ch: &str) -> Option<char> {
    if !font?.trim().eq_ignore_ascii_case("wingdings") {
        return None;
    }
    let mut chars = ch.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let code = match c as u32 {
        c @ 0xF020..=0xF0FF => c - 0xF000,
        c @ 0x20..=0xFF => c,
        _ => return None,
    };
    char::from_u32(match code {
        0x46 => 0x261D,
        0x4A => 0xE425,
        0x6C..=0x77 => 0xE437 + (code - 0x6C),
        0x9F => 0xE467,
        0xA7 => 0xE46F,
        0xA8 => 0xE470,
        0xD8 => 0xE49E,
        0xE0 => 0xE4A6,
        0xE8 => 0xE4AE,
        0xF0 => 0xE4B6,
        0xFB..=0xFC => 0xE4C1 + (code - 0xFB),
        0xFE => 0xE4C4,
        _ => return None,
    })
}

/// Wingdings code points that serve as bullets, after the Unicode
/// mappings LibreOffice and the Unicode Consortium's Wingdings table use.
fn wingdings(code: u32) -> Option<&'static str> {
    Some(match code {
        0x46 => "\u{261E}", // white right pointing index
        0x4A => "\u{263A}", // smiling face
        0x6C => "\u{25CF}", // black circle
        0x6D => "\u{274D}", // shadowed white circle
        0x6E => "\u{25A0}", // black square
        0x6F => "\u{25A1}", // white square
        0x70 => "\u{25A2}", // white square, rounded corners
        0x71 => "\u{2751}", // lower right shadowed white square
        0x72 => "\u{2752}", // upper right shadowed white square
        0x73 => "\u{2B27}", // black medium lozenge
        0x74 => "\u{29EB}", // black lozenge
        0x75 => "\u{25C6}", // black diamond
        0x76 => "\u{2756}", // black diamond minus white X
        0x77 => "\u{2B25}", // black medium diamond
        0x9F => "\u{2022}", // bullet
        0xA7 => "\u{25AA}", // black small square
        0xA8 => "\u{25FB}", // white medium square
        0xD8 => "\u{27A2}", // three-D top-lighted rightwards arrowhead
        0xE0 => "\u{2192}", // rightwards arrow
        0xE8 => "\u{2794}", // heavy wide-headed rightwards arrow
        0xF0 => "\u{21E8}", // rightwards white arrow
        0xFB => "\u{2718}", // heavy ballot X
        0xFC => "\u{2714}", // heavy check mark
        0xFE => "\u{2611}", // ballot box with check
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{opensymbol_bullet, unicode_bullet};

    #[test]
    fn a_wingdings_bullet_has_the_opensymbol_glyph_impress_draws() {
        assert_eq!(opensymbol_bullet(Some("Wingdings"), "§"), Some('\u{E46F}'));
        assert_eq!(opensymbol_bullet(Some(" wingdings "), "v"), Some('\u{E441}'));
        assert_eq!(opensymbol_bullet(Some("Wingdings"), "\u{F0A7}"), Some('\u{E46F}'), "private-use form");
        assert_eq!(opensymbol_bullet(Some("Wingdings"), "l"), Some('\u{E437}'));
        assert_eq!(opensymbol_bullet(Some("Wingdings"), "w"), Some('\u{E442}'));
        assert_eq!(opensymbol_bullet(Some("Wingdings"), "\u{FC}"), Some('\u{E4C2}'));
        assert_eq!(opensymbol_bullet(Some("Wingdings"), "a"), None, "not a bullet we map");
        assert_eq!(opensymbol_bullet(Some("Wingdings 2"), "§"), None);
        assert_eq!(opensymbol_bullet(Some("Symbol"), "\u{B7}"), None);
        assert_eq!(opensymbol_bullet(None, "§"), None);
        assert_eq!(opensymbol_bullet(Some("Wingdings"), "ab"), None);
    }

    #[test]
    fn every_unicode_wingdings_bullet_has_an_opensymbol_glyph() {
        for code in 0x20u32..=0xFF {
            let ch = char::from_u32(code).expect("a byte is a char").to_string();
            assert_eq!(
                opensymbol_bullet(Some("Wingdings"), &ch).is_some(),
                unicode_bullet(Some("Wingdings"), &ch).is_some(),
                "Wingdings U+{code:04X}"
            );
        }
    }

    #[test]
    fn wingdings_bullets_show_their_glyphs() {
        assert_eq!(unicode_bullet(Some("Wingdings"), "§"), Some("\u{25AA}"));
        assert_eq!(unicode_bullet(Some("Wingdings"), "v"), Some("\u{2756}"));
        assert_eq!(unicode_bullet(Some("Wingdings"), "ü"), Some("\u{2714}"));
        assert_eq!(unicode_bullet(Some("Wingdings"), "\u{F0A7}"), Some("\u{25AA}"), "private-use form");
        assert_eq!(unicode_bullet(Some("Symbol"), "·"), Some("\u{2022}"));
        assert_eq!(unicode_bullet(Some("Wingdings 2"), "\u{F09F}"), Some("\u{2B1D}"));
        assert_eq!(unicode_bullet(Some("Wingdings 2"), "\u{9F}"), Some("\u{2B1D}"));
    }

    #[test]
    fn other_fonts_and_unmapped_characters_are_left_alone() {
        assert_eq!(unicode_bullet(Some("Arial"), "•"), None);
        assert_eq!(unicode_bullet(Some("Courier New"), "o"), None);
        assert_eq!(unicode_bullet(None, "§"), None);
        assert_eq!(unicode_bullet(Some("Wingdings"), "A"), None);
        assert_eq!(unicode_bullet(Some("Wingdings"), "ab"), None);
    }

    #[test]
    fn every_mapped_wingdings_bullet_resolves() {
        // One case per arm of `wingdings()`: each mapping is the glyph the
        // deck draws, and an unasserted arm is how a wrong glyph ships
        // behind green tests.
        let cases: &[(u32, &str)] = &[
            (0x46, "\u{261E}"),
            (0x4A, "\u{263A}"),
            (0x6C, "\u{25CF}"),
            (0x6D, "\u{274D}"),
            (0x6E, "\u{25A0}"),
            (0x6F, "\u{25A1}"),
            (0x70, "\u{25A2}"),
            (0x71, "\u{2751}"),
            (0x72, "\u{2752}"),
            (0x73, "\u{2B27}"),
            (0x74, "\u{29EB}"),
            (0x75, "\u{25C6}"),
            (0x76, "\u{2756}"),
            (0x77, "\u{2B25}"),
            (0x9F, "\u{2022}"),
            (0xA7, "\u{25AA}"),
            (0xA8, "\u{25FB}"),
            (0xD8, "\u{27A2}"),
            (0xE0, "\u{2192}"),
            (0xE8, "\u{2794}"),
            (0xF0, "\u{21E8}"),
            (0xFB, "\u{2718}"),
            (0xFC, "\u{2714}"),
            (0xFE, "\u{2611}"),
        ];
        for (code, glyph) in cases {
            let ch = char::from_u32(*code).expect("mapped code is a char");
            assert_eq!(
                unicode_bullet(Some("Wingdings"), &ch.to_string()),
                Some(*glyph),
                "Wingdings U+{code:04X}",
            );
        }
    }

    #[test]
    fn wingdings_2_and_symbol_tables_resolve_fully() {
        let wingdings_2: &[(u32, &str)] =
            &[(0x97, "\u{25CF}"), (0x98, "\u{2B24}"), (0x9F, "\u{2B1D}")];
        for (code, glyph) in wingdings_2 {
            let ch = char::from_u32(*code).expect("mapped code is a char");
            assert_eq!(
                unicode_bullet(Some("Wingdings 2"), &ch.to_string()),
                Some(*glyph),
                "Wingdings 2 U+{code:04X}",
            );
        }
        assert_eq!(unicode_bullet(Some("Wingdings 2"), "A"), None);

        let symbol: &[(u32, &str)] = &[
            (0xB7, "\u{2022}"),
            (0xA8, "\u{2666}"),
            (0xAE, "\u{2192}"),
            (0xD8, "\u{00AC}"),
        ];
        for (code, glyph) in symbol {
            let ch = char::from_u32(*code).expect("mapped code is a char");
            assert_eq!(
                unicode_bullet(Some("Symbol"), &ch.to_string()),
                Some(*glyph),
                "Symbol U+{code:04X}",
            );
        }
        assert_eq!(unicode_bullet(Some("Symbol"), "A"), None);
    }

    #[test]
    fn guards_reject_what_no_table_maps() {
        assert_eq!(unicode_bullet(Some(""), "§"), None, "empty font");
        assert_eq!(unicode_bullet(Some("   "), "§"), None, "blank font");
        assert_eq!(unicode_bullet(Some("Webdings"), "§"), None, "unknown font");
        assert_eq!(
            unicode_bullet(Some("  WINGDINGS  "), "§"),
            Some("\u{25AA}"),
            "font matches after trim and lowercase",
        );
        assert_eq!(unicode_bullet(Some("Wingdings"), ""), None, "empty bullet");
        assert_eq!(
            unicode_bullet(Some("Wingdings"), "\u{F0A7}x"),
            None,
            "private-use form must still be one character",
        );
        assert_eq!(
            unicode_bullet(Some("Wingdings"), "\u{1F}"),
            None,
            "below the mapped range",
        );
        assert_eq!(
            unicode_bullet(Some("Wingdings"), "\u{100}"),
            None,
            "above Latin-1, below the private-use range",
        );
        assert_eq!(
            unicode_bullet(Some("Wingdings"), "\u{F041}"),
            None,
            "private-use form of an unmapped code is still unmapped",
        );
    }
}
