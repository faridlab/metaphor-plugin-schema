//! Low-level marker predicates and line-comparison helpers.
//!
//! Both the [single-marker](super::single_marker) and
//! [paired-methods](super::paired_methods) mergers, plus the
//! [unprotected-code](super::unprotected) scanner, share these primitives:
//!
//! - `is_custom_start_marker` / `is_custom_end_marker` — recognise
//!   `// <<< CUSTOM` and `// END CUSTOM` while ignoring doc comments that
//!   *mention* the marker string.
//! - `is_whole_line_custom_marker` — distinguishes a bare structural
//!   marker line from an inline marker (code with a trailing tag).
//! - `find_anchor_line` — walks backwards to find the nearest stable line
//!   we can pin a CUSTOM block to, skipping unhelpful closing braces.
//! - `normalize_line` — fuzzy-match key used by anchor matching and dedup.

/// Normalise a line for fuzzy comparison: trim whitespace, strip `.clone()`
/// calls, and collapse double spaces. Centralised so future normalisation
/// improvements apply everywhere anchors and dedup checks are run.
pub(super) fn normalize_line(line: &str) -> String {
    line.trim().replace(".clone()", "").replace("  ", " ")
}

/// Whether a line contains a real `// <<< CUSTOM` start marker.
///
/// The marker must BE the line's first comment — not merely mentioned inside
/// one. Doc comments (`///`, `//!`) and prose comments that reference the
/// marker string ("add the field in the // <<< CUSTOM section …") are NOT
/// markers: treating them as markers creates ghost blocks whose captured
/// content is then re-inserted at the ghost's anchor, scrambling the file.
///
/// Two marker shapes are honoured:
/// - bare:   `// <<< CUSTOM` ... `// END CUSTOM`
/// - named:  `// <<< CUSTOM <SECTION> START >>>` ... `// <<< CUSTOM <SECTION> END >>>`
///
/// The named END line *also* contains `// <<< CUSTOM`, so a naive
/// `contains("// <<< CUSTOM")` check misreads it as a START — leaving the
/// block without a recognised close and causing its content to be wiped on
/// regen. We disambiguate by the ` START >>>` / ` END >>>` suffix.
pub(super) fn is_custom_start_marker(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("///") || trimmed.starts_with("//!") {
        return false;
    }
    // A named END line is never a start, even though it contains `// <<< CUSTOM`.
    if is_named_custom_end(line) {
        return false;
    }
    is_named_custom_start(line) || comment_starts_with(line, "<<< CUSTOM")
}

/// Whether a line contains a real `// END CUSTOM` end marker. Doc comments
/// and prose that merely mention "END CUSTOM" are excluded for the same
/// reason as [`is_custom_start_marker`]. Recognises both the bare
/// (`// END CUSTOM`) and named (`// <<< CUSTOM <SECTION> END >>>`) shapes.
pub(super) fn is_custom_end_marker(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("///") || trimmed.starts_with("//!") {
        return false;
    }
    is_named_custom_end(line) || comment_starts_with(line, "END CUSTOM")
}

/// Named paired format `// <<< CUSTOM <SECTION> START >>>`. The ` START >>>`
/// suffix distinguishes it from the matching named END line.
fn is_named_custom_start(line: &str) -> bool {
    comment_starts_with(line, "<<< CUSTOM") && line.contains("START >>>")
}

/// Named paired format `// <<< CUSTOM <SECTION> END >>>`. This line contains
/// `<<< CUSTOM`, so callers must check it BEFORE the bare `// <<< CUSTOM` start
/// test (see [`is_custom_start_marker`]).
fn is_named_custom_end(line: &str) -> bool {
    comment_starts_with(line, "<<< CUSTOM") && line.contains("END >>>")
}

/// Whether the line's FIRST `//` comment begins with `prefix`. `//` sequences
/// inside string literals are skipped, so a trailing tag after a string
/// (`let u = "https://x"; // <<< CUSTOM - note`) still counts. A comment that
/// mentions the marker mid-prose does not.
fn comment_starts_with(line: &str, prefix: &str) -> bool {
    first_comment_content(line).is_some_and(|c| c.starts_with(prefix))
}

/// The line with its trailing `//` comment removed (a `//` inside a string
/// literal does not count), so `pub mod x; // note` compares equal to
/// `pub mod x;`.
pub(super) fn strip_line_comment(line: &str) -> &str {
    match first_comment_content(line) {
        // The comment content is a suffix of `line`; everything before its
        // `//` introducer is the code part.
        Some(comment) => line
            .get(..line.len().saturating_sub(comment.len()))
            .map_or(line, |head| head.trim_end().trim_end_matches("//")),
        None => line,
    }
}

/// Content following the line's first `//` comment introducer, ignoring `//`
/// inside string literals. `None` when the line carries no comment.
fn first_comment_content(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut i = 0;
    while i + 1 < bytes.len() {
        let c = bytes[i];
        if in_string {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_string = false;
            }
        } else if c == b'"' {
            in_string = true;
        } else if c == b'/' && bytes[i + 1] == b'/' {
            return Some(line[i + 2..].trim_start());
        }
        i += 1;
    }
    None
}

/// Whether the line is PURELY a CUSTOM marker with no other content (e.g.
/// `    // <<< CUSTOM` or `    // END CUSTOM`). These are structural markers
/// that bracket content rather than content themselves.
///
/// Inline markers like `mod foo; // <<< CUSTOM - Extension` return false —
/// the Rust code preceding the marker IS preservable content.
pub(super) fn is_whole_line_custom_marker(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.starts_with("//") || trimmed.starts_with("///") || trimmed.starts_with("//!") {
        return false;
    }
    let after = trimmed[2..].trim_start();
    after.starts_with("<<< CUSTOM") || after.starts_with("END CUSTOM")
}

/// Walk backwards from `start_index` to find the nearest non-empty,
/// non-CUSTOM line. Pure closing braces are skipped — they aren't unique
/// enough as anchors and tend to match at wrong positions in regen content.
pub(super) fn find_anchor_line(existing_lines: &[&str], start_index: usize) -> Option<String> {
    if start_index == 0 {
        return None;
    }
    let mut j = start_index - 1;
    loop {
        let prev = existing_lines[j].trim();
        if !prev.is_empty() && !is_custom_start_marker(prev) && !is_custom_end_marker(prev) {
            // Pure punctuation (`}`, `});`, `));`, `],` …) never serves as an
            // anchor: closers repeat throughout a file and vanish or match at
            // the wrong scope between regens — the backbone-accounting
            // v0.6.1 regen lost two blocks to `));` anchors.
            if is_pure_closer(prev) {
                if j == 0 {
                    return None;
                }
                j -= 1;
                continue;
            }
            return Some(existing_lines[j].to_string());
        }
        if j == 0 {
            return None;
        }
        j -= 1;
    }
}

/// A line made only of closing punctuation — brace/paren/bracket closers,
/// commas, and semicolons. Never unique enough to anchor a CUSTOM block.
fn is_pure_closer(line: &str) -> bool {
    !line.is_empty()
        && line
            .chars()
            .all(|c| matches!(c, '}' | ')' | ']' | ',' | ';' | ' '))
}
