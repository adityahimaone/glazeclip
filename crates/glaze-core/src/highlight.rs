//! Lightweight zero-bloat syntax tokenizer for Code cards.

use serde::{Deserialize, Serialize};

use crate::classify::CodeLanguage;

/// Syntax token category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenKind {
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Function,
    Punctuation,
    Plain,
}

/// Byte-indexed token span into the original source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSpan {
    pub kind: TokenKind,
    pub start: usize,
    pub end: usize,
}

impl TokenSpan {
    pub fn slice<'a>(&self, source: &'a str) -> &'a str {
        &source[self.start..self.end]
    }
}

/// Tokenizes `source` into contiguous non-overlapping `TokenSpan`s.
pub fn tokenize(source: &str, language: Option<CodeLanguage>) -> Vec<TokenSpan> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];

        // Line comments: //, #, --
        if (b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
            || (b == b'#'
                && matches!(
                    language,
                    Some(CodeLanguage::Python | CodeLanguage::Shell) | None
                ))
            || (b == b'-'
                && i + 1 < len
                && bytes[i + 1] == b'-'
                && matches!(language, Some(CodeLanguage::Sql)))
        {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push_span(&mut spans, TokenKind::Comment, start, i);
            continue;
        }

        // Block comments: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            push_span(&mut spans, TokenKind::Comment, start, i);
            continue;
        }

        // String literals: "...", '...', `...`
        if b == b'"' || b == b'\'' || b == b'`' {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            push_span(&mut spans, TokenKind::String, start, i);
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            push_span(&mut spans, TokenKind::Number, start, i);
            continue;
        }

        // Identifiers / Keywords / Types / Functions
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &source[start..i];
            let kind = if is_keyword(ident, language) {
                TokenKind::Keyword
            } else if bytes.get(i) == Some(&b'(') {
                TokenKind::Function
            } else if ident.as_bytes()[0].is_ascii_uppercase()
                && ident.bytes().any(|c| c.is_ascii_lowercase())
            {
                TokenKind::Type
            } else {
                TokenKind::Plain
            };
            push_span(&mut spans, kind, start, i);
            continue;
        }

        // Punctuation
        if b.is_ascii_punctuation() {
            let start = i;
            i += 1;
            push_span(&mut spans, TokenKind::Punctuation, start, i);
            continue;
        }

        // Whitespace / UTF-8 plain text
        let start = i;
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
        push_span(&mut spans, TokenKind::Plain, start, i);
    }

    spans
}

fn push_span(spans: &mut Vec<TokenSpan>, kind: TokenKind, start: usize, end: usize) {
    if start == end {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.kind == kind && last.end == start && kind == TokenKind::Plain {
            last.end = end;
            return;
        }
    }
    spans.push(TokenSpan { kind, start, end });
}

fn is_keyword(ident: &str, language: Option<CodeLanguage>) -> bool {
    if matches!(language, Some(CodeLanguage::Sql)) {
        return matches!(
            ident.to_ascii_uppercase().as_str(),
            "SELECT"
                | "FROM"
                | "WHERE"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "CREATE"
                | "TABLE"
                | "JOIN"
                | "LEFT"
                | "RIGHT"
                | "INNER"
                | "ON"
                | "GROUP"
                | "ORDER"
                | "BY"
                | "LIMIT"
                | "AND"
                | "OR"
                | "NOT"
                | "AS"
                | "NULL"
        );
    }

    matches!(
        ident,
        "fn" | "pub"
            | "let"
            | "mut"
            | "const"
            | "static"
            | "struct"
            | "enum"
            | "impl"
            | "trait"
            | "use"
            | "mod"
            | "match"
            | "if"
            | "else"
            | "elif"
            | "for"
            | "while"
            | "loop"
            | "in"
            | "return"
            | "break"
            | "continue"
            | "async"
            | "await"
            | "function"
            | "var"
            | "class"
            | "interface"
            | "type"
            | "export"
            | "import"
            | "from"
            | "def"
            | "pass"
            | "lambda"
            | "func"
            | "package"
            | "defer"
            | "go"
            | "guard"
            | "true"
            | "false"
            | "null"
            | "nil"
            | "None"
            | "True"
            | "False"
            | "self"
            | "Self"
            | "this"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_rust_snippet_completely() {
        let src = "pub fn add(a: i32) -> i32 { // sum\n    a + 1\n}";
        let spans = tokenize(src, Some(CodeLanguage::Rust));
        let reconstructed: String = spans.iter().map(|s| s.slice(src)).collect();
        assert_eq!(reconstructed, src);
        assert!(spans
            .iter()
            .any(|s| s.kind == TokenKind::Keyword && s.slice(src) == "fn"));
        assert!(spans
            .iter()
            .any(|s| s.kind == TokenKind::Function && s.slice(src) == "add"));
        assert!(spans.iter().any(|s| s.kind == TokenKind::Comment));
        assert!(spans
            .iter()
            .any(|s| s.kind == TokenKind::Number && s.slice(src) == "1"));
    }
}
