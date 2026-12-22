//! Literal substring search.
//!
//! `ILIKE` gives `%` and `_` a meaning of their own, so text typed into a search
//! box reaches SQL as a pattern: `%` matches every row, and a name that contains
//! a `%` cannot be found at all. Every search in the tree escapes through here,
//! which is the only way two searches cannot drift.
//!
//! The same module splits the operator's box into words: SQL compares each word
//! against the record's haystack with `public.search_matches`, which also folds
//! accents, so `chango azucar` finds `Azúcar Chango`.

/// The escape character the queries declare with `ESCAPE`. It is written there
/// as `E'\\'`, so the meaning does not depend on `standard_conforming_strings`.
pub const ESCAPE: char = '\\';

/// Longest search term a list accepts, in characters.
///
/// A name or a document fragment is short. The bound keeps the bind parameter
/// and the resulting pattern predictable without being tight enough that
/// anybody typing a real search notices it.
pub const MAX_QUERY_CHARS: usize = 100;

/// The operator's text as a usable search term, or `None` when the box is
/// empty.
///
/// Trims, drops control characters, collapses every run of whitespace into a
/// single space, and cuts the term at [`MAX_QUERY_CHARS`]. Control characters
/// are dropped because no name or document carries one and a `\0` from
/// percent-decoding cannot be bound as PostgreSQL text at all; cutting is silent
/// by design, since only the first characters can narrow a list and an over-long
/// box must not become an error.
pub fn normalize(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let collapsed = collapse_whitespace(&cleaned);
    if collapsed.is_empty() {
        return None;
    }
    let bounded: String = collapsed.chars().take(MAX_QUERY_CHARS).collect();
    Some(bounded.trim_end().to_string())
}

/// One literal `LIKE` pattern per whitespace-separated word, for a word-order
/// insensitive match.
///
/// The result already carries the surrounding `%` around each escaped word, so
/// a caller binds the whole slice as an array parameter and never concatenates
/// wildcards of its own. An empty or whitespace-only input yields no patterns;
/// callers already reject that case in [`normalize`].
pub fn patterns(raw: &str) -> Vec<String> {
    raw.split_whitespace().map(contains).collect()
}

/// The operator's single word as a literal `LIKE` pattern for a substring
/// match.
///
/// Transitional: modules whose search is not migrated yet still bind this one
/// pattern; the function becomes private once the last module migrates.
pub fn contains(raw: &str) -> String {
    let mut pattern = String::with_capacity(raw.len() + 2);
    pattern.push('%');
    for ch in raw.chars() {
        if ch == ESCAPE || ch == '%' || ch == '_' {
            pattern.push(ESCAPE);
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

/// Joins the input's words with single spaces and drops leading and trailing
/// whitespace.
fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_each_word_and_escapes_the_three_metacharacters() {
        assert_eq!(patterns("flour"), vec!["%flour%"]);
        assert_eq!(patterns("50%"), vec!["%50\\%%"]);
        assert_eq!(patterns("under_score"), vec!["%under\\_score%"]);
        assert_eq!(patterns("back\\slash"), vec!["%back\\\\slash%"]);
        assert!(patterns("").is_empty());
        assert!(patterns("   ").is_empty());
    }

    #[test]
    fn splits_the_box_into_one_pattern_per_word() {
        assert_eq!(patterns("chango azucar"), vec!["%chango%", "%azucar%"]);
        assert_eq!(
            patterns("  chango \t azucar\n"),
            vec!["%chango%", "%azucar%"]
        );
    }

    #[test]
    fn normalize_trims_and_rejects_a_blank_box() {
        assert_eq!(normalize("  flour \n"), Some("flour".to_string()));
        assert_eq!(normalize("   "), None);
        assert_eq!(normalize(""), None);
    }

    #[test]
    fn normalize_collapses_internal_whitespace_runs() {
        assert_eq!(
            normalize("  azucar \t  chango  "),
            Some("azucar chango".to_string())
        );
    }

    #[test]
    fn normalize_drops_control_characters() {
        assert_eq!(normalize("flo\0ur"), Some("flour".to_string()));
        assert_eq!(normalize("\t\r\n"), None);
    }

    #[test]
    fn normalize_cuts_the_term_at_the_bound() {
        let long = "a".repeat(MAX_QUERY_CHARS + 50);
        assert_eq!(
            normalize(&long).map(|term| term.chars().count()),
            Some(MAX_QUERY_CHARS)
        );
    }

    #[test]
    fn accented_text_is_kept_for_unaccent_to_fold() {
        assert_eq!(patterns("Lácteos"), vec!["%Lácteos%"]);
    }
}
