//! Lightweight lexical syntax highlighter for fenced markdown code blocks.
//!
//! Zero-dependency, `wasm32-wasip3`-safe, and single-pass per line so large
//! transcripts and streaming replies stay responsive.

use ratatui::style::{Modifier, Style};

use crate::engine::theme::MarkdownTheme;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    JsTs,
    Python,
    Go,
    Shell,
    Data,
    Sql,
    CStyle,
    Markup,
    Generic,
}

impl Lang {
    fn parse(raw: &str) -> Self {
        let tag = raw
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match tag.as_str() {
            "rs" | "rust" => Self::Rust,
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "javascript" | "typescript" => Self::JsTs,
            "py" | "python" | "py3" => Self::Python,
            "go" | "golang" => Self::Go,
            "sh" | "bash" | "zsh" | "fish" | "shell" | "console" => Self::Shell,
            "json" | "jsonc" | "yaml" | "yml" | "toml" => Self::Data,
            "sql" | "postgres" | "sqlite" => Self::Sql,
            "c" | "cpp" | "cc" | "cxx" | "h" | "hpp" | "java" | "cs" | "kt" | "swift" | "dart" => {
                Self::CStyle
            }
            "html" | "xml" | "svg" | "css" | "scss" => Self::Markup,
            _ => Self::Generic,
        }
    }

    fn allows_hash_comment(self) -> bool {
        matches!(
            self,
            Self::Python | Self::Shell | Self::Data | Self::Generic
        )
    }

    fn allows_slash_comment(self) -> bool {
        !matches!(self, Self::Python | Self::Sql)
    }
}

pub(super) struct CodeHighlighter {
    lang: Lang,
    block_comment_end: Option<&'static str>,
}

impl CodeHighlighter {
    pub(super) fn new(lang_tag: &str) -> Self {
        Self {
            lang: Lang::parse(lang_tag),
            block_comment_end: None,
        }
    }

    pub(super) fn highlight_line(
        &mut self,
        line: &str,
        theme: MarkdownTheme,
    ) -> Vec<(char, Style)> {
        let bg = theme.code_block_bg;
        let base = Style::default().bg(bg).fg(theme.code_block_fg);
        let comment = Style::default()
            .bg(bg)
            .fg(theme.syntax.comment)
            .add_modifier(Modifier::ITALIC);
        let string_st = Style::default().bg(bg).fg(theme.syntax.string);
        let keyword_st = Style::default().bg(bg).fg(theme.syntax.keyword);
        let number_st = Style::default().bg(bg).fg(theme.syntax.number);
        let type_st = Style::default().bg(bg).fg(theme.syntax.type_name);
        let fn_st = Style::default().bg(bg).fg(theme.syntax.function);
        let punct_st = Style::default().bg(bg).fg(theme.syntax.punctuation);

        let mut out = Vec::with_capacity(line.len());
        let bytes = line.as_bytes();
        let mut i = 0usize;

        while i < line.len() {
            if let Some(end_tok) = self.block_comment_end {
                if let Some(pos) = line[i..].find(end_tok) {
                    let stop = i + pos + end_tok.len();
                    push_slice(&mut out, &line[i..stop], comment);
                    self.block_comment_end = None;
                    i = stop;
                    continue;
                }
                push_slice(&mut out, &line[i..], comment);
                break;
            }

            let rest = &line[i..];
            if self.lang.allows_slash_comment() && rest.starts_with("//") {
                push_slice(&mut out, rest, comment);
                break;
            }
            if self.lang == Lang::Sql && rest.starts_with("--") {
                push_slice(&mut out, rest, comment);
                break;
            }
            if rest.starts_with("/*") {
                self.block_comment_end = Some("*/");
                push_slice(&mut out, "/*", comment);
                i += 2;
                continue;
            }
            if self.lang == Lang::Markup && rest.starts_with("<!--") {
                self.block_comment_end = Some("-->");
                push_slice(&mut out, "<!--", comment);
                i += 4;
                continue;
            }
            if rest.starts_with('#')
                && self.lang.allows_hash_comment()
                && !rest.starts_with("#[")
                && !rest.starts_with("#![")
                && !is_c_preprocessor(rest)
            {
                push_slice(&mut out, rest, comment);
                break;
            }

            let ch = rest.chars().next().unwrap_or(' ');
            if ch == '"' || ch == '`' {
                let end = scan_quoted(line, i, ch);
                let is_json_key = self.lang == Lang::Data
                    && ch == '"'
                    && line[end..].trim_start().starts_with(':');
                let st = if is_json_key { type_st } else { string_st };
                push_slice(&mut out, &line[i..end], st);
                i = end;
                continue;
            }

            if ch == '\'' {
                if self.lang == Lang::Rust {
                    let (end, is_lifetime) = scan_rust_apostrophe(line, i);
                    let st = if is_lifetime { type_st } else { string_st };
                    push_slice(&mut out, &line[i..end], st);
                    i = end;
                    continue;
                }
                let end = scan_quoted(line, i, '\'');
                push_slice(&mut out, &line[i..end], string_st);
                i = end;
                continue;
            }

            if ch == '@' && line[i + 1..].chars().next().is_some_and(is_ident_start) {
                let end = scan_ident(line, i + 1);
                push_slice(&mut out, &line[i..end], fn_st);
                i = end;
                continue;
            }

            if ch.is_ascii_digit() {
                let end = scan_number(bytes, i);
                push_slice(&mut out, &line[i..end], number_st);
                i = end;
                continue;
            }

            if is_ident_start(ch) {
                let end = scan_ident(line, i);
                let ident = &line[i..end];
                let tail = &line[end..];
                let st = if is_literal_word(ident) {
                    number_st
                } else if is_keyword(ident, self.lang) {
                    keyword_st
                } else if self.lang == Lang::Data && tail.trim_start().starts_with(':') {
                    type_st
                } else if tail.starts_with('!') || tail.trim_start().starts_with('(') {
                    fn_st
                } else if is_type_name(ident) {
                    type_st
                } else {
                    base
                };
                push_slice(&mut out, ident, st);
                i = end;
                continue;
            }

            let next = i + ch.len_utf8();
            let st = if is_punctuation(ch) { punct_st } else { base };
            out.push((ch, st));
            i = next;
        }

        out
    }
}

fn push_slice(out: &mut Vec<(char, Style)>, s: &str, style: Style) {
    for ch in s.chars() {
        out.push((ch, style));
    }
}

fn scan_quoted(s: &str, start: usize, quote: char) -> usize {
    let mut escaped = false;
    let mut iter = s[start + quote.len_utf8()..].char_indices();
    for (offset, ch) in &mut iter {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return start + quote.len_utf8() + offset + ch.len_utf8();
        }
    }
    s.len()
}

fn scan_rust_apostrophe(s: &str, start: usize) -> (usize, bool) {
    let after = &s[start + 1..];
    if after.starts_with('\\') {
        return (scan_quoted(s, start, '\''), false);
    }
    let mut chars = after.chars();
    let Some(first) = chars.next() else {
        return (start + 1, false);
    };
    if chars.next() == Some('\'') && first != '\'' {
        return (start + 1 + first.len_utf8() + 1, false);
    }
    if is_ident_start(first) {
        let end = scan_ident(s, start + 1);
        return (end, true);
    }
    (start + 1, false)
}

fn scan_ident(s: &str, start: usize) -> usize {
    let mut end = start;
    for (off, ch) in s[start..].char_indices() {
        if is_ident_continue(ch) {
            end = start + off + ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric()
            || b == b'_'
            || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit())
        {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn is_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '{' | '}'
            | '['
            | ']'
            | '('
            | ')'
            | '.'
            | ','
            | ':'
            | ';'
            | '+'
            | '-'
            | '*'
            | '/'
            | '='
            | '<'
            | '>'
            | '!'
            | '&'
            | '|'
            | '^'
            | '~'
            | '?'
            | '%'
            | '#'
    )
}

fn is_c_preprocessor(rest: &str) -> bool {
    let trimmed = rest.trim_start_matches('#').trim_start();
    trimmed.starts_with("include")
        || trimmed.starts_with("define")
        || trimmed.starts_with("ifdef")
        || trimmed.starts_with("ifndef")
        || trimmed.starts_with("endif")
        || trimmed.starts_with("pragma")
}

fn is_literal_word(word: &str) -> bool {
    matches!(
        word,
        "true" | "false" | "True" | "False" | "null" | "nil" | "None" | "undefined" | "NaN"
    )
}

fn is_type_name(word: &str) -> bool {
    if matches!(
        word,
        "bool"
            | "char"
            | "str"
            | "usize"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "f32"
            | "f64"
            | "void"
            | "int"
            | "string"
            | "number"
            | "boolean"
            | "any"
            | "unknown"
            | "never"
            | "Self"
            | "String"
            | "Vec"
            | "Option"
            | "Result"
            | "Arc"
            | "Box"
            | "Some"
            | "Ok"
            | "Err"
    ) {
        return true;
    }
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.any(|c| c.is_ascii_lowercase())
}

fn is_keyword(word: &str, lang: Lang) -> bool {
    let common = matches!(
        word,
        "if" | "else"
            | "for"
            | "while"
            | "loop"
            | "break"
            | "continue"
            | "return"
            | "match"
            | "switch"
            | "case"
            | "default"
            | "fn"
            | "func"
            | "function"
            | "def"
            | "let"
            | "const"
            | "var"
            | "mut"
            | "pub"
            | "struct"
            | "enum"
            | "impl"
            | "trait"
            | "type"
            | "interface"
            | "class"
            | "extends"
            | "implements"
            | "use"
            | "mod"
            | "crate"
            | "super"
            | "self"
            | "this"
            | "import"
            | "export"
            | "from"
            | "as"
            | "in"
            | "of"
            | "where"
            | "async"
            | "await"
            | "try"
            | "catch"
            | "finally"
            | "throw"
            | "yield"
            | "new"
            | "delete"
            | "typeof"
            | "sizeof"
            | "unsafe"
            | "dyn"
            | "move"
            | "ref"
            | "static"
            | "extern"
    );
    if common {
        return true;
    }
    match lang {
        Lang::Python => matches!(
            word,
            "and"
                | "or"
                | "not"
                | "is"
                | "lambda"
                | "with"
                | "pass"
                | "raise"
                | "elif"
                | "except"
                | "global"
                | "nonlocal"
                | "assert"
        ),
        Lang::Go => matches!(
            word,
            "package" | "go" | "defer" | "chan" | "select" | "range" | "map" | "fallthrough"
        ),
        Lang::Shell => matches!(
            word,
            "then" | "fi" | "elif" | "done" | "do" | "esac" | "local" | "readonly"
        ),
        Lang::Sql => matches!(
            word,
            "SELECT"
                | "FROM"
                | "WHERE"
                | "JOIN"
                | "LEFT"
                | "RIGHT"
                | "INNER"
                | "ON"
                | "GROUP"
                | "BY"
                | "ORDER"
                | "LIMIT"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "CREATE"
                | "TABLE"
                | "DROP"
                | "ALTER"
                | "AND"
                | "OR"
                | "NOT"
                | "NULL"
                | "AS"
                | "select"
                | "from"
                | "where"
                | "join"
                | "on"
                | "group"
                | "by"
                | "order"
                | "limit"
                | "insert"
                | "into"
                | "values"
                | "update"
                | "set"
                | "create"
                | "table"
                | "and"
                | "or"
                | "not"
        ),
        _ => false,
    }
}
