//! Spelling suggestions for any dictionary: the words a few edits away from a
//! misspelled one (Levenshtein distance and common substitutions).

/// Up to eight corrections of `word`, nearest first, among those that
/// `is_correct` accepts. They are lower case: the caller restores capitals.
pub fn suggest(word: &str, is_correct: impl Fn(&str) -> bool) -> Vec<String> {
    let word_lower = word.to_lowercase();
    let mut results: Vec<(usize, String)> = Vec::new();
    // Generate candidate corrections (1-2 edit distance)
    let candidates = generate_candidates(&word_lower);
    for c in candidates {
        if !c.is_empty() && is_correct(&c) && !results.iter().any(|(_, seen)| *seen == c) {
            let dist = levenshtein(&word_lower, &c);
            results.push((dist, c));
        }
    }
    results.sort_by_key(|(d, _)| *d);
    results.truncate(8);
    results.into_iter().map(|(_, w)| w).collect()
}

fn generate_candidates(word: &str) -> Vec<String> {
    let mut v = Vec::new();
    let chars: Vec<char> = word.chars().collect();
    let n = chars.len();
    // Deletions
    for i in 0..n {
        let s: String = chars[..i].iter().chain(&chars[i + 1..]).collect();
        v.push(s);
    }
    // Transpositions (saturating: an empty word has no adjacent pair to swap)
    for i in 0..n.saturating_sub(1) {
        let mut c = chars.clone();
        c.swap(i, i + 1);
        v.push(c.into_iter().collect());
    }
    // Common single-char substitutions
    let subs = [
        ('i', 'e'),
        ('e', 'i'),
        ('a', 'e'),
        ('e', 'a'),
        ('o', 'u'),
        ('u', 'o'),
        ('c', 's'),
        ('s', 'c'),
    ];
    for i in 0..n {
        for (a, b) in subs {
            let mut c = chars.clone();
            if c[i] == a {
                c[i] = b;
                v.push(c.into_iter().collect());
            }
        }
    }
    // Insertions (common double letters)
    for i in 0..=n {
        for ch in ['e', 's', 'l', 'r', 'n', 't'] {
            let s: String = chars[..i]
                .iter()
                .chain(std::iter::once(&ch))
                .chain(&chars[i..])
                .collect();
            v.push(s);
        }
    }
    v
}

fn levenshtein(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let n = ac.len();
    let m = bc.len();
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr = vec![0; m + 1];
    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = if ac[i - 1] == bc[j - 1] { 0 } else { 1 };
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
}

// typos:off
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_the_accepted_words_nearest_first() {
        let words = ["the", "te", "ten"];
        assert_eq!(suggest("Teh", |w| words.contains(&w)), ["te", "the"]);
        assert!(suggest("teh", |_| false).is_empty());
    }

    /// "helllo" is one deletion away from "hello" in three ways.
    #[test]
    fn a_suggestion_is_offered_once() {
        assert_eq!(suggest("helllo", |w| w == "hello"), ["hello"]);
    }

    /// Deleting the only letter leaves nothing to offer.
    #[test]
    fn nothing_is_not_a_suggestion() {
        assert!(suggest("x", str::is_empty).is_empty());
    }

    #[test]
    fn at_most_eight_suggestions() {
        assert_eq!(suggest("hello", |_| true).len(), 8);
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("", ""), 0);
        assert_eq!(levenshtein("a", "a"), 0);
        assert_eq!(levenshtein("xyz", ""), 3);
    }

    #[test]
    fn levenshtein_known_edit_distances() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("flaw", "lawn"), 2);
        assert_eq!(levenshtein("abc", "abcd"), 1);
        // Plain Levenshtein counts a transposition as two edits.
        assert_eq!(levenshtein("teh", "the"), 2);
    }

    #[test]
    fn generate_candidates_includes_all_edit_kinds() {
        let c = generate_candidates("cat");
        for want in [
            "at", "ct", "ca", "act", "cta", "sat", "cet", "ceat", "cats", "scat",
        ] {
            assert!(c.iter().any(|s| s == want), "missing candidate {want}");
        }
    }

    #[test]
    fn generate_candidates_count_matches_edit_span() {
        // n=3 "cat": 3 deletions + 2 transpositions + 2 applicable substitutions
        // ('c'→'s', 'a'→'e') + 4×6 insertions = 31.
        assert_eq!(generate_candidates("cat").len(), 31);
        // n=5 "hello": 5 + 4 + 3 ('e'→'i'/'a', 'o'→'u') + 6×6 = 48.
        assert_eq!(generate_candidates("hello").len(), 48);
    }

    #[test]
    fn generate_candidates_handles_empty_word() {
        // n=0: no deletions, no transpositions (the 0..n-1 underflow of #172),
        // no substitutions — only the 1×6 insertion loop applies.
        let c = generate_candidates("");
        assert_eq!(c.len(), 6);
        for want in ["e", "s", "l", "r", "n", "t"] {
            assert!(c.iter().any(|s| s == want), "missing candidate {want}");
        }
    }

    #[test]
    fn generate_candidates_handles_single_char_word() {
        // n=1 is the other transposition-loop boundary: 1 deletion + 0
        // transpositions + 1 substitution ('a'→'e') + 2×6 insertions = 14.
        assert_eq!(generate_candidates("a").len(), 14);
    }
}
// typos:on
