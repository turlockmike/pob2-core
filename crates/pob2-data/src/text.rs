//! Text normalisation shared by the pack compiler and the build importers (CAP-01 §5.3, CAP-02 §6.1).

use std::borrow::Cow;

/// Reduce GGG markup to display text, mirroring PoB2 `escapeGGGString`:
/// `<tag>{text}` → `text`, `[Tag|Display]` → `Display`, `[Display]` → `Display`.
/// Text without markup is returned borrowed.
// @spec CAP-01#5.3, CAP-02#6.1
pub fn strip_markup(s: &str) -> Cow<'_, str> {
    if !s.contains('[') && !s.contains('<') {
        return Cow::Borrowed(s);
    }
    // Pass 1: <tag>{text} -> text
    let mut step1 = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(lt) = rest.find('<') {
        let after = &rest[lt..];
        let parsed = after.find('>').and_then(|gt| {
            let tag = &after[1..gt];
            if tag.is_empty() || tag.contains('>') {
                return None;
            }
            let body = &after[gt + 1..];
            if !body.starts_with('{') {
                return None;
            }
            body.find('}').map(|close| (gt + 1 + close + 1, &body[1..close]))
        });
        match parsed {
            Some((consumed, inner)) if !inner.is_empty() => {
                step1.push_str(&rest[..lt]);
                step1.push_str(inner);
                rest = &rest[lt + consumed..];
            }
            _ => {
                step1.push_str(&rest[..=lt]);
                rest = &rest[lt + 1..];
            }
        }
    }
    step1.push_str(rest);

    // Pass 2: [A|B] -> B, [A] -> A (no nesting in GGG markup)
    let mut out = String::with_capacity(step1.len());
    let mut rest = step1.as_str();
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        match after.find(']') {
            Some(close) if close > 0 && !after[..close].contains('[') => {
                let inner = &after[..close];
                out.push_str(&rest[..open]);
                match inner.rfind('|') {
                    Some(bar) if bar + 1 < inner.len() => out.push_str(&inner[bar + 1..]),
                    Some(_) => out.push_str(inner),
                    None => out.push_str(inner),
                }
                rest = &after[close + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    if out == s {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(out)
    }
}

/// Lower-case key used by every case-insensitive name index.
// @spec CAP-01#5.4
pub fn fold_key(s: &str) -> String {
    s.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // @spec CAP-01#5.3, CAP-02#6.1
    fn strips_ggg_markup() {
        assert_eq!(strip_markup("+100 to [Spirit|Spirit]"), "+100 to Spirit");
        assert_eq!(strip_markup("+1 [Charm] Slot"), "+1 Charm Slot");
        assert_eq!(strip_markup("Allocates [auras23|Warlord Leader]"), "Allocates Warlord Leader");
        assert_eq!(
            strip_markup("8% increased [Reservation] [Efficiency] of [Minion] Skills"),
            "8% increased Reservation Efficiency of Minion Skills"
        );
        assert_eq!(strip_markup("[ShamanOnlyMods|Bonded]: +40 to maximum Life"), "Bonded: +40 to maximum Life");
        assert_eq!(strip_markup("<default>{This item can be anointed}"), "This item can be anointed");
        assert!(matches!(strip_markup("plain text"), Cow::Borrowed(_)));
        assert_eq!(strip_markup("unbalanced [bracket"), "unbalanced [bracket");
        assert_eq!(strip_markup("a < b"), "a < b");
    }
}
