//! Literal substring search.
//!
//! `ILIKE` gives `%` and `_` a meaning of their own, so text typed into a search
//! box reaches SQL as a pattern: `%` matches every row, and a name that contains
//! a `%` cannot be found at all. Every search in the tree escapes through here,
//! which is the only way two searches cannot drift.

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
/// Trims, drops control characters, and cuts the term at [`MAX_QUERY_CHARS`].
/// Control characters are dropped because no name or document carries one and
/// a `\0` from percent-decoding cannot be bound as PostgreSQL text at all;
/// cutting is silent by design, since only the first characters can narrow a
/// list and an over-long box must not become an error.
pub fn normalize(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_QUERY_CHARS).collect())
}

/// The operator's text as a literal `LIKE` pattern for a substring match.
///
/// The result already carries the surrounding `%`, so a caller binds it as-is
/// and never concatenates wildcards of its own.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_the_text_and_escapes_the_three_metacharacters() {
        assert_eq!(contains("flour"), "%flour%");
        assert_eq!(contains("50%"), "%50\\%%");
        assert_eq!(contains("under_score"), "%under\\_score%");
        assert_eq!(contains("back\\slash"), "%back\\\\slash%");
        assert_eq!(contains(""), "%%");
    }

    #[test]
    fn normalize_trims_and_rejects_a_blank_box() {
        assert_eq!(normalize("  flour \n"), Some("flour".to_string()));
        assert_eq!(normalize("   "), None);
        assert_eq!(normalize(""), None);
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
    fn accented_text_is_left_alone() {
        assert_eq!(contains("Lácteos"), "%Lácteos%");
    }
}
