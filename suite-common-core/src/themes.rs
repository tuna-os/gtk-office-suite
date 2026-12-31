// themes.rs — the suite's built-in themes, shared by the three apps.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// One family of looks in GNOME's accent colours, so a report, its
// spreadsheet and its slides can match: Decks dresses a deck in one
// (`decks_core::templates`), Letters a document (`letters_core::theme`)
// and Tables a range of cells (`tables_core::table_style`). Only the
// colours and fonts live here; what each app does with them is its own.
//
// The fonts are ones the GNOME runtime has: Adwaita Sans, and Palatino
// (drawn in TeX Gyre Pagella there, in Palatino itself in Word).

/// One theme's colours and font. Colours are `RRGGBB`, upper case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuiteTheme {
    pub name: &'static str,
    /// What it looks like, for a tooltip and assistive technology.
    pub description: &'static str,
    pub font: &'static str,
    /// The theme's own colour, for rules and decorations. Too light for
    /// small text in some themes; text uses `strong`.
    pub accent: &'static str,
    /// The accent deep enough to read as text on white, and to carry
    /// white text.
    pub strong: &'static str,
    /// Dark text.
    pub ink: &'static str,
    /// Secondary text.
    pub muted: &'static str,
    /// The accent as a pale fill under dark text (a banded row).
    pub tint: &'static str,
}

/// GNOME's interface font.
pub const SANS: &str = "Adwaita Sans";
/// The family's serif.
pub const SERIF: &str = "Palatino Linotype";

/// The family, in the order every chooser lists it.
pub const THEMES: [SuiteTheme; 8] = [
    SuiteTheme { name: "Adwaita", description: "Clean and blue, like GNOME itself", font: SANS, accent: "3584E4", strong: "1C71D8", ink: "241F31", muted: "5E5C64", tint: "E8F1FC" },
    SuiteTheme { name: "Midnight", description: "Deep indigo, for a dark opening", font: SANS, accent: "7D8CF0", strong: "28283C", ink: "1D1D20", muted: "5E5C64", tint: "EEEEF6" },
    SuiteTheme { name: "Lagoon", description: "Calm teal", font: SANS, accent: "2190A4", strong: "11697A", ink: "16323A", muted: "4F646A", tint: "E2F3F5" },
    SuiteTheme { name: "Evergreen", description: "Forest greens", font: SANS, accent: "3A944A", strong: "26703A", ink: "1C3324", muted: "4F6355", tint: "E6F4E8" },
    SuiteTheme { name: "Ember", description: "Warm orange", font: SANS, accent: "ED5B00", strong: "B83E00", ink: "3D1F14", muted: "6E5549", tint: "FDEEE3" },
    SuiteTheme { name: "Blossom", description: "Soft pink", font: SANS, accent: "D56199", strong: "A93A70", ink: "3B1B2C", muted: "6C5360", tint: "FBEAF2" },
    SuiteTheme { name: "Orchid", description: "Rich purple", font: SANS, accent: "9141AC", strong: "7A3394", ink: "2E1A36", muted: "61536A", tint: "F4EAF8" },
    SuiteTheme { name: "Sandstone", description: "Earthy browns with a classic serif", font: SERIF, accent: "B5835A", strong: "7A5230", ink: "3D2E22", muted: "6B5A4B", tint: "F6EFE6" },
];

/// The theme called `name`.
pub fn by_name(name: &str) -> Option<&'static SuiteTheme> {
    THEMES.iter().find(|t| t.name == name)
}

/// The WCAG contrast ratio between two `RRGGBB` colours, 1 to 21: 4.5 is
/// what text needs, 3 what large text does. 1 when either is not a colour.
pub fn contrast(a: &str, b: &str) -> f64 {
    let luminance = |hex: &str| {
        let (r, g, b) = crate::color::Color::from_hex(hex)?.to_f64();
        let linear = |v: f64| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        Some(0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b))
    };
    let (Some(a), Some(b)) = (luminance(a), luminance(b)) else { return 1.0 };
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_is_wcags() {
        assert!((contrast("000000", "FFFFFF") - 21.0).abs() < 1e-9);
        assert!((contrast("777777", "FFFFFF") - 4.48).abs() < 0.01);
        assert!((contrast("123456", "123456") - 1.0).abs() < 1e-9);
    }

    #[test]
    fn every_theme_is_readable() {
        for t in THEMES {
            for (what, text, ground) in [
                ("accent text", t.strong, "FFFFFF"),
                ("accent text on a band", t.strong, t.tint),
                ("white on the accent", "FFFFFF", t.strong),
                ("text", t.ink, "FFFFFF"),
                ("text on a band", t.ink, t.tint),
                ("secondary text", t.muted, "FFFFFF"),
            ] {
                let ratio = contrast(text, ground);
                // A band's accent text is a bold total: large text's 3.
                let need = if what == "accent text on a band" { 3.0 } else { 4.5 };
                assert!(ratio >= need, "{}: {what} is {ratio:.2}", t.name);
            }
        }
    }

    #[test]
    fn themes_are_found_by_name() {
        assert_eq!(by_name("Orchid").map(|t| t.accent), Some("9141AC"));
        assert_eq!(by_name("Nope"), None);
        let names: std::collections::HashSet<_> = THEMES.iter().map(|t| t.name).collect();
        assert_eq!(names.len(), THEMES.len());
    }
}
