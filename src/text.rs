//! Text bounds shared by the layers that store free text.
//!
//! A column is `text` because the operator's note has no fixed shape, not
//! because the row may grow without limit: a header or a note that arrives
//! oversized is truncated at the boundary, never rejected. Refusing a purchase
//! because somebody pasted a paragraph into the note field would lose the
//! document to protect a storage detail.

/// Longest note kept on a ledger row or a document header.
pub const MAX_NOTE_LEN: usize = 500;

/// Longest captured `User-Agent` kept on a session row.
///
/// Browsers send well under 256 bytes; the bound exists so a client cannot
/// decide how large the session table grows.
pub const MAX_USER_AGENT_LEN: usize = 512;

/// Longest external document reference kept on a purchase.
///
/// Supplier invoice and receipt numbers are short; the bound keeps the column
/// and its trigram index predictable without being tight enough that a real
/// document number is ever cut.
pub const MAX_EXTERNAL_REFERENCE_LEN: usize = 120;

/// Cuts `value` to at most `max` characters, on a character boundary.
///
/// `chars().take(max)` on a `String` would allocate; slicing by character
/// index keeps the caller's borrow and never splits a multi-byte character.
pub fn truncate_chars(value: &str, max: usize) -> &str {
    value
        .char_indices()
        .nth(max)
        .map_or(value, |(cut, _)| &value[..cut])
}

/// Trims a note and bounds it, treating blank as absent.
///
/// Truncate rather than reject: a long note is no reason to lose the movement
/// or the document being recorded.
pub fn truncate_note(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, MAX_NOTE_LEN).to_string())
}

/// Trims a supplier document reference and bounds it, treating blank as absent.
///
/// Same contract as [`truncate_note`]: the operator's text is kept, never
/// rejected, and clearing the field is expressed as `None` (SQL `NULL`)
/// instead of an empty string nobody can search for.
pub fn truncate_external_reference(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, MAX_EXTERNAL_REFERENCE_LEN).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_counts_characters_not_bytes() {
        // Four bytes per character: a byte-based cut would panic or split.
        let value = "🚚".repeat(10);
        assert_eq!(truncate_chars(&value, 3), "🚚🚚🚚");
        assert_eq!(truncate_chars(&value, 10), value);
        assert_eq!(truncate_chars(&value, 99), value);
        assert_eq!(truncate_chars(&value, 0), "");
    }

    #[test]
    fn a_note_keeps_its_bound_and_blank_notes_stay_absent() {
        assert_eq!(truncate_note(None), None);
        assert_eq!(truncate_note(Some("   ")), None);
        assert_eq!(
            truncate_note(Some("  invoice 42  ")).as_deref(),
            Some("invoice 42")
        );

        let long = "x".repeat(MAX_NOTE_LEN + 100);
        assert_eq!(
            truncate_note(Some(&long)).unwrap().chars().count(),
            MAX_NOTE_LEN
        );
    }

    #[test]
    fn an_external_reference_keeps_its_bound_and_blank_stays_absent() {
        assert_eq!(MAX_EXTERNAL_REFERENCE_LEN, 120);
        assert_eq!(truncate_external_reference(None), None);
        assert_eq!(truncate_external_reference(Some("   ")), None);
        assert_eq!(
            truncate_external_reference(Some("  Invoice A 001-000456  ")).as_deref(),
            Some("Invoice A 001-000456")
        );

        // Two bytes per character: the cut must land on a character boundary.
        let long = "ñ".repeat(MAX_EXTERNAL_REFERENCE_LEN + 40);
        let bounded = truncate_external_reference(Some(&long)).expect("a long reference is kept");
        assert_eq!(bounded.chars().count(), MAX_EXTERNAL_REFERENCE_LEN);
        assert_eq!(bounded.len(), MAX_EXTERNAL_REFERENCE_LEN * 2);
    }
}
