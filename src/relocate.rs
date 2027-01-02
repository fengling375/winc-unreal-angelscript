//! Token scanning helpers for scope-aware rename. Comments and the contents of string
//! literals are skipped; every token records the member-access operators (`.` / `::`) directly
//! before and after it and whether it is a member declaration name inside a type body.

use crate::as_parser::{Pos, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokKind {
    Ident,
    Keyword,
    Number,
    Str,
    Punct(char),
    DoubleColon,
    Macro,
}

#[derive(Debug, Clone)]
pub struct Tok {
    pub kind: TokKind,
    pub text: String,
    pub span: Span,
    /// Byte offset of the token start.
    pub byte: usize,
    /// `Some(true)` when the token is directly after `::`, `Some(false)` after `.`.
    pub preceded_by: Option<bool>,
    /// `Some(true)` when the token is directly followed by `::`, `Some(false)` by `.`.
    pub followed_by: Option<bool>,
    /// True for a member declaration name inside a `class` / `struct` / `interface` /
    /// `enum` body (`int Value;`, `void Reset()`).
    pub is_member_decl: bool,
}

const KEYWORDS: &[&str] = &[
    "if",
    "else",
    "for",
    "while",
    "do",
    "switch",
    "case",
    "default",
    "return",
    "break",
    "continue",
    "class",
    "struct",
    "enum",
    "interface",
    "namespace",
    "import",
    "mixin",
    "event",
    "const",
    "auto",
    "this",
    "super",
    "true",
    "false",
    "null",
    "nullptr",
    "public",
    "private",
    "protected",
    "local",
    "shared",
    "out",
    "in",
    "inout",
    "override",
    "access",
    "property",
    "new",
    "delete",
    "cast",
    "try",
    "catch",
    "static",
    "final",
    "abstract",
    "void",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "float",
    "float32",
    "double",
    "bool",
    "string",
    "editor_only",
];

const UE_MACROS: &[&str] = &[
    "UCLASS",
    "USTRUCT",
    "UENUM",
    "UFUNCTION",
    "UPROPERTY",
    "UMETA",
    "UPARAM",
    "UDELEGATE",
];

pub fn line_starts(src: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

fn pos_at(src: &str, lines: &[usize], byte: usize) -> Pos {
    let idx = lines.partition_point(|&s| s <= byte).saturating_sub(1);
    let start = lines[idx];
    let col = src[start..byte.min(src.len())].chars().count() as u32;
    Pos {
        line: idx as u32,
        col,
    }
}

/// Lexes `src` into tokens, skipping comments and the contents of string literals.
pub fn lex_tokens(src: &str) -> Vec<Tok> {
    let b = src.as_bytes();
    let n = b.len();
    let lines = line_starts(src);
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0usize;
    let span = |a: usize, z: usize| Span {
        start: pos_at(src, &lines, a),
        end: pos_at(src, &lines, z),
    };
    while i < n {
        let c = b[i];
        if c == b'\n' || c == b' ' || c == b'\t' || c == b'\r' {
            i += 1;
            continue;
        }
        if c == b'/' && i + 1 < n && b[i + 1] == b'/' {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < n && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        if c == b'#' {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'"' || c == b'\'' {
            let q = c;
            let s = i;
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if b[i] == q {
                    i += 1;
                    break;
                }
                if b[i] == b'\n' {
                    break;
                }
                i += 1;
            }
            out.push(Tok {
                kind: TokKind::Str,
                text: String::new(),
                span: span(s, i),
                byte: s,
                preceded_by: None,
                followed_by: None,
                is_member_decl: false,
            });
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let text = src[s..i].to_owned();
            let kind = if UE_MACROS.contains(&text.as_str()) {
                TokKind::Macro
            } else if KEYWORDS.contains(&text.as_str()) {
                TokKind::Keyword
            } else {
                TokKind::Ident
            };
            out.push(Tok {
                kind,
                text,
                span: span(s, i),
                byte: s,
                preceded_by: None,
                followed_by: None,
                is_member_decl: false,
            });
            continue;
        }
        if c.is_ascii_digit() {
            let s = i;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok {
                kind: TokKind::Number,
                text: src[s..i].to_owned(),
                span: span(s, i),
                byte: s,
                preceded_by: None,
                followed_by: None,
                is_member_decl: false,
            });
            continue;
        }
        if c == b':' && i + 1 < n && b[i + 1] == b':' {
            let s = i;
            i += 2;
            out.push(Tok {
                kind: TokKind::DoubleColon,
                text: "::".into(),
                span: span(s, i),
                byte: s,
                preceded_by: None,
                followed_by: None,
                is_member_decl: false,
            });
            continue;
        }
        let s = i;
        i += 1;
        out.push(Tok {
            kind: TokKind::Punct(c as char),
            text: (c as char).to_string(),
            span: span(s, i),
            byte: s,
            preceded_by: None,
            followed_by: None,
            is_member_decl: false,
        });
    }
    for k in 0..out.len() {
        out[k].preceded_by = if k > 0 {
            match out[k - 1].kind {
                TokKind::Punct('.') => Some(false),
                TokKind::DoubleColon => Some(true),
                _ => None,
            }
        } else {
            None
        };
        out[k].followed_by = if k + 1 < out.len() {
            match out[k + 1].kind {
                TokKind::Punct('.') => Some(false),
                TokKind::DoubleColon => Some(true),
                _ => None,
            }
        } else {
            None
        };
    }
    mark_member_decls(&mut out);
    out
}

/// Marks identifiers that declare a member inside a type body: an identifier at the type's
/// own brace depth preceded by a type-ish token (`Ident`, `>`, `&`, `]`, `*`) and followed by
/// `;`, `=`, `(`, `,` or `[`.
fn mark_member_decls(tokens: &mut [Tok]) {
    let mut depth: usize = 0;
    let mut type_depths: Vec<usize> = Vec::new();
    let mut pending_type = false;
    for i in 0..tokens.len() {
        match tokens[i].kind {
            TokKind::Keyword
                if matches!(
                    tokens[i].text.as_str(),
                    "class" | "struct" | "interface" | "enum"
                ) =>
            {
                pending_type = true;
            }
            TokKind::Punct('{') => {
                depth += 1;
                if pending_type {
                    type_depths.push(depth);
                    pending_type = false;
                }
            }
            TokKind::Punct('}') => {
                if type_depths.last() == Some(&depth) {
                    type_depths.pop();
                }
                depth = depth.saturating_sub(1);
            }
            TokKind::Punct(';') => pending_type = false,
            TokKind::Ident if type_depths.last() == Some(&depth) => {
                let next_ok = tokens
                    .get(i + 1)
                    .is_some_and(|t| matches!(t.kind, TokKind::Punct(';' | '=' | '(' | ',' | '[')));
                let prev_ok = i > 0
                    && matches!(
                        tokens[i - 1].kind,
                        TokKind::Ident | TokKind::Punct('>' | '&' | ']' | '*')
                    );
                if next_ok && prev_ok {
                    tokens[i].is_member_decl = true;
                }
            }
            _ => {}
        }
    }
}
