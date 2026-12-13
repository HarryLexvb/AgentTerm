//! Safe processing of free-form search input.

pub const MAX_TOKENS: usize = 8;
pub const MAX_TOKEN_LEN: usize = 64;

/// Splits user input into bounded, control-free tokens.
pub fn tokens(input: &str) -> Vec<String> {
    input
        .split_whitespace()
        .map(|t| crate::sanitize::clean(t, false))
        .filter(|t| !t.is_empty())
        .take(MAX_TOKENS)
        .map(|t| t.chars().take(MAX_TOKEN_LEN).collect())
        .collect()
}

/// FTS5 prefix phrase for a token, or `None` when it has no indexable characters.
/// Every token is quoted, so FTS operators in user input are inert.
pub fn fts_phrase(token: &str) -> Option<String> {
    token.chars().any(char::is_alphanumeric).then(|| format!("\"{}\"*", token.replace('"', "\"\"")))
}

/// LIKE pattern (use with `ESCAPE '\'`) matching the token anywhere.
pub fn like_pattern(token: &str) -> String {
    let mut s = String::from("%");
    for c in token.chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_and_bounds() {
        assert_eq!(tokens("  foo   bar\x1b "), ["foo", "bar"]);
        assert_eq!(tokens(&"a ".repeat(50)).len(), MAX_TOKENS);
        assert_eq!(tokens(&"x".repeat(500))[0].len(), MAX_TOKEN_LEN);
    }

    #[test]
    fn fts_input_is_inert() {
        assert_eq!(fts_phrase("foo").unwrap(), "\"foo\"*");
        assert_eq!(fts_phrase("a\"b OR c*").unwrap(), "\"a\"\"b OR c*\"*");
        assert_eq!(fts_phrase("---"), None);
    }

    #[test]
    fn like_escapes_wildcards() {
        assert_eq!(like_pattern("50%_\\"), "%50\\%\\_\\\\%");
    }
}
