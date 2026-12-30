//! Neutralizes untrusted text before it reaches the terminal.

/// Removes control characters (including ESC and C1), bidi overrides and
/// zero-width controls. Newlines are kept when `keep_newlines`; tabs become spaces.
pub fn clean(input: &str, keep_newlines: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '\n' if keep_newlines => out.push('\n'),
            '\n' | '\r' | '\t' => out.push(' '),
            c if c.is_control() => {}
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Single-line form, truncated to `max` characters.
pub fn one_line(input: &str, max: usize) -> String {
    let s = clean(input, false);
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&s, max)
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escape_sequences() {
        let s = clean("a\x1b[31mred\x1b]0;title\x07b\u{202E}c\u{9b}", true);
        assert!(!s.contains('\x1b') && !s.contains('\x07') && !s.contains('\u{202E}') && !s.contains('\u{9b}'));
        assert!(s.starts_with("a[31mred"));
    }

    #[test]
    fn newlines_and_truncation() {
        assert_eq!(clean("a\nb", true), "a\nb");
        assert_eq!(clean("a\nb\tc", false), "a b c");
        assert_eq!(one_line("  hello   world  ", 100), "hello world");
        assert_eq!(truncate_chars("héllo wörld", 5), "héll…");
    }
}
