//! Lua source text for the script editor: tokens to colour, lines named in error messages.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    Number,
    String,
    Comment,
    /// Names, operators and white space.
    Other,
}

const KEYWORDS: [&str; 23] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "global", "goto",
    "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// Splits the source into tokens that together are the whole text. Accepts unfinished code.
pub fn tokens(source: &str) -> Vec<(TokenKind, &str)> {
    let mut out = Vec::new();
    let mut rest = source;
    // Start of the text that belongs to no other token yet.
    let mut other = source;
    while let Some(first) = rest.chars().next() {
        let (kind, len) = token(rest, first);
        if kind != TokenKind::Other {
            let before = &other[..other.len() - rest.len()];
            if !before.is_empty() {
                out.push((TokenKind::Other, before));
            }
            out.push((kind, &rest[..len]));
            other = &rest[len..];
        }
        rest = &rest[len..];
    }
    if !other.is_empty() {
        out.push((TokenKind::Other, other));
    }
    out
}

/// Kind and length of the token at the start of `s`.
fn token(s: &str, first: char) -> (TokenKind, usize) {
    if let Some(comment) = s.strip_prefix("--") {
        let len = long_bracket(comment).map(|n| n + 2);
        let line = || s.find('\n').unwrap_or(s.len());
        return (TokenKind::Comment, len.unwrap_or_else(line));
    }
    match first {
        '"' | '\'' => (TokenKind::String, quoted(s, first)),
        '[' => match long_bracket(s) {
            Some(len) => (TokenKind::String, len),
            None => (TokenKind::Other, 1),
        },
        'a'..='z' | 'A'..='Z' | '_' => {
            let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
            let len = s.find(|c| !is_name(c)).unwrap_or(s.len());
            if KEYWORDS.contains(&&s[..len]) {
                (TokenKind::Keyword, len)
            } else {
                (TokenKind::Other, len)
            }
        }
        '0'..='9' => (TokenKind::Number, number(s)),
        '.' if s[1..].starts_with(|c: char| c.is_ascii_digit()) => (TokenKind::Number, number(s)),
        // `a..1` is not a number.
        '.' => (TokenKind::Other, s.find(|c| c != '.').unwrap_or(s.len())),
        _ => (TokenKind::Other, first.len_utf8()),
    }
}

fn number(s: &str) -> usize {
    let hex = s.starts_with("0x") || s.starts_with("0X");
    let exponent = if hex { ['p', 'P'] } else { ['e', 'E'] };
    let mut previous = ' ';
    let end = s.find(|c: char| {
        let sign = matches!(c, '+' | '-') && exponent.contains(&previous);
        previous = c;
        !(sign || c == '.' || c.is_ascii_alphanumeric())
    });
    end.unwrap_or(s.len())
}

/// Length of a string in quotes; an unfinished one ends with the line.
fn quoted(s: &str, quote: char) -> usize {
    let mut escaped = false;
    for (i, c) in s.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '\n' => return i,
            c if c == quote => return i + 1,
            _ => {}
        }
    }
    s.len()
}

/// Length of `[[…]]` or `[=[…]=]` at the start of `s`.
fn long_bracket(s: &str) -> Option<usize> {
    let level = s.strip_prefix('[')?.find(|c| c != '=')?;
    let start = level + 2;
    if s.as_bytes()[start - 1] != b'[' {
        return None;
    }
    let close = format!("]{}]", "=".repeat(level));
    Some(match s[start..].find(&close) {
        Some(i) => start + i + close.len(),
        None => s.len(),
    })
}

/// The first line (from 1) of `chunk` that an error message or its traceback names: `chunk:12:`.
pub fn error_line(error: &str, chunk: &str) -> Option<usize> {
    let mark = format!("{chunk}:");
    error.match_indices(&mark).find_map(|(i, _)| {
        let (line, _) = error[i + mark.len()..].split_once(':')?;
        line.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::TokenKind::*;
    use super::*;

    fn coloured(source: &str) -> Vec<(TokenKind, &str)> {
        let all = tokens(source);
        let text: std::string::String = all.iter().map(|t| t.1).collect();
        assert_eq!(text, source);
        all.into_iter().filter(|t| t.0 != Other).collect()
    }

    #[test]
    fn kinds() {
        assert_eq!(
            coloured("local ende = 'a\\'b' .. 0x1F -- done\nreturn x1, 1.5e-3+.5"),
            [
                (Keyword, "local"),
                (String, "'a\\'b'"),
                (Number, "0x1F"),
                (Comment, "-- done"),
                (Keyword, "return"),
                (Number, "1.5e-3"),
                (Number, ".5"),
            ]
        );
    }

    #[test]
    fn long_brackets() {
        assert_eq!(
            coloured("a[b[1]] = [=[x]]\ny]=] --[[c\nd]] end"),
            [
                (Number, "1"),
                (String, "[=[x]]\ny]=]"),
                (Comment, "--[[c\nd]]"),
                (Keyword, "end"),
            ]
        );
    }

    #[test]
    fn unfinished_and_unicode() {
        assert_eq!(
            coloured("x = \"äö\nend"),
            [(String, "\"äö"), (Keyword, "end")]
        );
        assert_eq!(coloured("ä '\\ü"), [(String, "'\\ü")]);
        assert_eq!(coloured("--[[ ö"), [(Comment, "--[[ ö")]);
        for source in [
            "", "[", "[=", "[==", "--", "--[", "'", "'\\", ".", "..", "0x",
        ] {
            coloured(source);
        }
    }

    #[test]
    fn error_lines() {
        let line = |text| error_line(text, "editor");
        assert_eq!(
            line("editor:3: boom\nstack traceback:\n\teditor:7: in x"),
            Some(3)
        );
        assert_eq!(
            line("boom\nstack traceback:\n\t[C]: in error\n\teditor:7: in x"),
            Some(7)
        );
        assert_eq!(line("editor: 3 things"), None);
        assert_eq!(line("out of memory"), None);
    }
}
