//! `@spec` tag extraction from comment text (README §5.8 "Tag").

use crate::Tag;

/// Whether a token is shaped like an anchor (`CAP-NN…`, `README…`, or anything with `#`).
// @spec README#5.8, README#5.8.2
fn looks_like_anchor(tok: &str) -> bool {
    tok.starts_with("CAP-") || tok.starts_with("README") || tok.contains('#')
}

/// Extract every spec-tag anchor from comment lines given as `(line, text)`.
///
/// After the tag keyword (optionally followed by `:`), comma/space separated anchor-shaped tokens are
/// taken until the first token that is not anchor-shaped, so trailing prose is allowed. A
/// tag keyword with no anchor yields a tag with an empty id, which R2 reports.
// @spec README#5.8, README#5.8.2
pub fn parse_tags<S: AsRef<str>>(lines: &[(usize, S)]) -> Vec<Tag> {
    let mut out = Vec::new();
    for (line, text) in lines {
        let mut rest = text.as_ref();
        while let Some(pos) = rest.find("@spec") {
            let after = &rest[pos + "@spec".len()..];
            if after.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                rest = after;
                continue;
            }
            let after = after.strip_prefix(':').unwrap_or(after);
            let mut found = false;
            for raw in after.split(|c: char| c == ',' || c.is_whitespace()) {
                if raw.is_empty() {
                    continue;
                }
                if raw.starts_with("@spec") {
                    break;
                }
                let tok = raw
                    .trim_start_matches(['(', '[', '`'])
                    .trim_end_matches(['.', ';', ':', ')', ']', '`']);
                if !looks_like_anchor(tok) {
                    break;
                }
                out.push(Tag { id: tok.to_string(), line: *line });
                found = true;
            }
            if !found {
                out.push(Tag { id: String::new(), line: *line });
            }
            rest = after;
        }
    }
    out
}

/// Strip comment markers (`//`, `///`, `/*`, `*`, `*/`, `#`, `--`) from one comment line.
// @spec README#5.8
pub fn strip_comment_markers(line: &str) -> String {
    let t = line.trim();
    let t = t.trim_start_matches(['/', '!', '*', '#', '-']);
    let t = t.trim_end_matches("*/");
    t.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec README#5.8, README#5.8.2
    #[test]
    fn parses_lists_prose_and_empty_tags() {
        let lines = [
            (1, "@spec CAP-12#11, README#5.3 — the harness itself"),
            (2, "plain comment with no tag"),
            (3, "@spec: CAP-01#12.1."),
            (4, "@spec"),
            (5, "@specification is not a tag"),
            (6, "@spec CAP-02 bare cap is still collected (and later rejected)"),
            (7, "@spec (CAP-03#6.2) @spec README#5.8.1"),
        ];
        let ids: Vec<(usize, String)> =
            parse_tags(&lines).into_iter().map(|t| (t.line, t.id)).collect();
        assert_eq!(
            ids,
            vec![
                (1, "CAP-12#11".to_string()),
                (1, "README#5.3".to_string()),
                (3, "CAP-01#12.1".to_string()),
                (4, String::new()),
                (6, "CAP-02".to_string()),
                (7, "CAP-03#6.2".to_string()),
                (7, "README#5.8.1".to_string()),
            ]
        );
    }

    // @spec README#5.8
    #[test]
    fn strips_every_comment_marker_style() {
        assert_eq!(strip_comment_markers("  /// @spec A#1"), "@spec A#1");
        assert_eq!(strip_comment_markers("// x"), "x");
        assert_eq!(strip_comment_markers(" * @spec B#2 */"), "@spec B#2");
        assert_eq!(strip_comment_markers("/** y */"), "y");
        assert_eq!(strip_comment_markers("# z"), "z");
        assert_eq!(strip_comment_markers("-- w"), "w");
    }
}
