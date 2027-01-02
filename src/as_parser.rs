//! Pure-Rust lexical scanner and lightweight structural parser for Unreal Engine AngelScript.
//!
//! Extracts classes (`UCLASS`), structs (`USTRUCT`), enums (`UENUM`), namespaces,
//! methods (`UFUNCTION`, `mixin`, `event`), properties (`UPROPERTY`), imports,
//! doc comments, identifier occurrences (for references/rename), and basic syntax diagnostics.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: u32, // 0-based
    pub col: u32,  // 0-based UTF-16 / char offset
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: Pos,
    pub end: Pos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Class,
    Struct,
    Enum,
    Interface,
    Namespace,
}

#[derive(Debug, Clone)]
pub struct ParsedParam {
    pub type_name: String,
    pub name: String,
    pub default_value: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedMethod {
    pub name: String,
    pub return_type: String,
    pub params: Vec<ParsedParam>,
    pub is_const: bool,
    pub is_override: bool,
    pub is_mixin: bool,
    pub is_event: bool,
    pub macro_spec: Option<String>,
    pub doc: Option<String>,
    pub span: Span,
    pub name_span: Span,
}

#[derive(Debug, Clone)]
pub struct ParsedProperty {
    pub name: String,
    pub type_name: String,
    pub macro_spec: Option<String>,
    pub doc: Option<String>,
    pub span: Span,
    pub name_span: Span,
}

#[derive(Debug, Clone)]
pub struct ParsedType {
    pub name: String,
    pub kind: TypeKind,
    pub super_type: Option<String>,
    pub namespace: Option<String>,
    pub macro_spec: Option<String>,
    pub doc: Option<String>,
    pub span: Span,
    pub name_span: Span,
    pub properties: Vec<ParsedProperty>,
    pub methods: Vec<ParsedMethod>,
    pub enum_values: Vec<(String, Span)>,
}

#[derive(Debug, Clone)]
pub struct SyntaxDiagnostic {
    pub span: Span,
    pub message: String,
    pub is_error: bool,
}

#[derive(Debug, Clone)]
pub struct TokenOccur {
    pub text: String,
    pub span: Span,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedModule {
    pub uri: String,
    pub path: String,
    pub imports: Vec<String>,
    pub types: Vec<ParsedType>,
    pub functions: Vec<ParsedMethod>,
    pub globals: Vec<ParsedProperty>,
    pub identifiers: Vec<TokenOccur>,
    pub diagnostics: Vec<SyntaxDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Ident,
    Number,
    StringLit,
    Punct(char),
    DoubleColon,
    Macro(String),
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    text: String,
    span: Span,
}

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

fn tokenize(src: &str) -> (Vec<Tok>, Vec<(u32, String)>, Vec<SyntaxDiagnostic>) {
    let mut tokens = Vec::new();
    let mut comments: Vec<(u32, String)> = Vec::new();
    let mut diags = Vec::new();

    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut line: u32 = 0;
    let mut col: u32 = 0;

    let mut brace_stack: Vec<(char, Pos)> = Vec::new();

    while i < n {
        let ch = chars[i];
        if ch == '\n' {
            line += 1;
            col = 0;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            col += 1;
            i += 1;
            continue;
        }

        // Line comment
        if ch == '/' && i + 1 < n && chars[i + 1] == '/' {
            let start_line = line;
            i += 2;
            col += 2;
            let mut text = String::new();
            while i < n && chars[i] != '\n' {
                text.push(chars[i]);
                i += 1;
                col += 1;
            }
            let cleaned = text.trim_start_matches('/').trim().to_owned();
            if !cleaned.is_empty() {
                comments.push((start_line, cleaned));
            }
            continue;
        }

        // Block comment
        if ch == '/' && i + 1 < n && chars[i + 1] == '*' {
            let start_pos = Pos { line, col };
            i += 2;
            col += 2;
            let mut text = String::new();
            let mut closed = false;
            while i < n {
                if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                    i += 2;
                    col += 2;
                    closed = true;
                    break;
                }
                if chars[i] == '\n' {
                    line += 1;
                    col = 0;
                    text.push('\n');
                } else {
                    col += 1;
                    text.push(chars[i]);
                }
                i += 1;
            }
            if !closed {
                diags.push(SyntaxDiagnostic {
                    span: Span {
                        start: start_pos,
                        end: Pos { line, col },
                    },
                    message: "Unterminated block comment".into(),
                    is_error: true,
                });
            } else {
                let cleaned = text
                    .lines()
                    .map(|l| l.trim().trim_start_matches('*').trim())
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !cleaned.is_empty() {
                    comments.push((line, cleaned));
                }
            }
            continue;
        }

        // Preprocessor line (#if / #endif / etc.)
        if ch == '#' {
            while i < n && chars[i] != '\n' {
                i += 1;
                col += 1;
            }
            continue;
        }

        // String literal (including f"..." and n"...")
        let is_prefixed_str = (ch == 'f' || ch == 'n') && i + 1 < n && chars[i + 1] == '"';
        if ch == '"' || ch == '\'' || is_prefixed_str {
            let start_pos = Pos { line, col };
            let quote = if is_prefixed_str {
                i += 1;
                col += 1;
                '"'
            } else {
                ch
            };
            i += 1;
            col += 1;
            let mut val = String::new();
            let mut closed = false;
            while i < n {
                let c = chars[i];
                if c == '\\' && i + 1 < n {
                    val.push(c);
                    val.push(chars[i + 1]);
                    i += 2;
                    col += 2;
                    continue;
                }
                if c == quote {
                    i += 1;
                    col += 1;
                    closed = true;
                    break;
                }
                if c == '\n' {
                    break;
                }
                val.push(c);
                i += 1;
                col += 1;
            }
            let end_pos = Pos { line, col };
            if !closed {
                diags.push(SyntaxDiagnostic {
                    span: Span {
                        start: start_pos,
                        end: end_pos,
                    },
                    message: "Unterminated string literal".into(),
                    is_error: true,
                });
            }
            tokens.push(Tok {
                kind: TokKind::StringLit,
                text: val,
                span: Span {
                    start: start_pos,
                    end: end_pos,
                },
            });
            continue;
        }

        // Identifier / keyword / UE macro
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start_pos = Pos { line, col };
            let mut text = String::new();
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                text.push(chars[i]);
                i += 1;
                col += 1;
            }
            let end_pos = Pos { line, col };
            let kind = if UE_MACROS.contains(&text.as_str()) {
                TokKind::Macro(text.clone())
            } else {
                TokKind::Ident
            };
            tokens.push(Tok {
                kind,
                text,
                span: Span {
                    start: start_pos,
                    end: end_pos,
                },
            });
            continue;
        }

        // Number
        if ch.is_ascii_digit() {
            let start_pos = Pos { line, col };
            let mut text = String::new();
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                text.push(chars[i]);
                i += 1;
                col += 1;
            }
            tokens.push(Tok {
                kind: TokKind::Number,
                text,
                span: Span {
                    start: start_pos,
                    end: Pos { line, col },
                },
            });
            continue;
        }

        // Double colon `::`
        if ch == ':' && i + 1 < n && chars[i + 1] == ':' {
            let start_pos = Pos { line, col };
            i += 2;
            col += 2;
            tokens.push(Tok {
                kind: TokKind::DoubleColon,
                text: "::".into(),
                span: Span {
                    start: start_pos,
                    end: Pos { line, col },
                },
            });
            continue;
        }

        // Single punctuation + delimiter balance tracking
        let start_pos = Pos { line, col };
        i += 1;
        col += 1;
        let end_pos = Pos { line, col };

        match ch {
            '{' | '(' | '[' => brace_stack.push((ch, start_pos)),
            '}' | ')' | ']' => {
                let expected = match ch {
                    '}' => '{',
                    ')' => '(',
                    ']' => '[',
                    _ => unreachable!(),
                };
                if let Some((open, _)) = brace_stack.last().copied() {
                    if open == expected {
                        brace_stack.pop();
                    } else {
                        diags.push(SyntaxDiagnostic {
                            span: Span {
                                start: start_pos,
                                end: end_pos,
                            },
                            message: format!(
                                "Mismatched closing '{ch}', expected closing for '{open}'"
                            ),
                            is_error: true,
                        });
                    }
                } else {
                    diags.push(SyntaxDiagnostic {
                        span: Span {
                            start: start_pos,
                            end: end_pos,
                        },
                        message: format!("Unexpected closing '{ch}'"),
                        is_error: true,
                    });
                }
            }
            _ => {}
        }

        tokens.push(Tok {
            kind: TokKind::Punct(ch),
            text: ch.to_string(),
            span: Span {
                start: start_pos,
                end: end_pos,
            },
        });
    }

    for (open, pos) in brace_stack {
        diags.push(SyntaxDiagnostic {
            span: Span {
                start: pos,
                end: Pos {
                    line: pos.line,
                    col: pos.col + 1,
                },
            },
            message: format!("Unclosed '{open}'"),
            is_error: true,
        });
    }

    (tokens, comments, diags)
}

fn find_doc_above(comments: &[(u32, String)], target_line: u32) -> Option<String> {
    if target_line == 0 {
        return None;
    }
    let mut lines = Vec::new();
    let mut expect = target_line - 1;
    for &(cline, ref text) in comments.iter().rev() {
        if cline == expect {
            lines.push(text.clone());
            if expect == 0 {
                break;
            }
            expect -= 1;
        } else if cline < expect {
            break;
        }
    }
    if lines.is_empty() {
        None
    } else {
        lines.reverse();
        Some(lines.join("\n"))
    }
}

fn skip_balanced(tokens: &[Tok], mut idx: usize, open: char, close: char) -> usize {
    if idx >= tokens.len() || tokens[idx].kind != TokKind::Punct(open) {
        return idx;
    }
    let mut depth = 0i32;
    while idx < tokens.len() {
        if tokens[idx].kind == TokKind::Punct(open) {
            depth += 1;
        } else if tokens[idx].kind == TokKind::Punct(close) {
            depth -= 1;
            if depth == 0 {
                return idx + 1;
            }
        }
        idx += 1;
    }
    // Unclosed delimiter (truncated input): end just past the last token instead of one
    // past the slice, so callers clamping with `end - 1` never see a terminator that is
    // not there.
    tokens.len().min(idx.max(1))
}

/// Tokens strictly inside an unclosed `open`..`close` region whose opening token is at
/// `open_idx`, i.e. `tokens[open_idx + 1..inner_end]`. For a closed group `inner_end` is
/// the closing delimiter, otherwise it is the end of the scanned region, so slices never
/// include the closing delimiter and never dangle past the end of the token list.
fn group_inner_end(group_end: usize, open_idx: usize) -> usize {
    if group_end > open_idx + 1 {
        group_end - 1
    } else {
        open_idx + 1
    }
}

/// True when the balanced group starting at `open_idx` was closed (its end token is the
/// matching closing delimiter), as opposed to running into the end of the input.
fn group_closed(
    tokens: &[Tok],
    open_idx: usize,
    open: char,
    close: char,
    group_end: usize,
) -> bool {
    group_end > open_idx
        && group_end <= tokens.len()
        && tokens[group_end - 1].kind == TokKind::Punct(close)
        && tokens[open_idx].kind == TokKind::Punct(open)
}

fn capture_macro_spec(tokens: &[Tok], idx: usize) -> (Option<String>, usize) {
    if idx + 1 < tokens.len() && tokens[idx + 1].kind == TokKind::Punct('(') {
        let end = skip_balanced(tokens, idx + 1, '(', ')');
        let inner_end = group_inner_end(end, idx + 1);
        let inner_start = (idx + 2).min(inner_end);
        let inner = tokens[inner_start..inner_end]
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        (Some(format!("{}({})", tokens[idx].text, inner.trim())), end)
    } else {
        (Some(tokens[idx].text.clone()), idx + 1)
    }
}

fn parse_params(slice: &[Tok]) -> Vec<ParsedParam> {
    if slice.is_empty() {
        return Vec::new();
    }
    let mut params = Vec::new();
    let mut start = 0;
    let mut angle = 0i32;
    let mut paren = 0i32;

    let mut groups: Vec<&[Tok]> = Vec::new();
    for (i, t) in slice.iter().enumerate() {
        match t.kind {
            TokKind::Punct('<') => angle += 1,
            TokKind::Punct('>') if angle > 0 => angle -= 1,
            TokKind::Punct('(') => paren += 1,
            TokKind::Punct(')') if paren > 0 => paren -= 1,
            TokKind::Punct(',') if angle == 0 && paren == 0 => {
                groups.push(&slice[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < slice.len() {
        groups.push(&slice[start..]);
    }

    for g in groups {
        if g.is_empty() {
            continue;
        }
        let eq_pos = g.iter().position(|t| t.kind == TokKind::Punct('='));
        let (decl, default_value) = match eq_pos {
            Some(p) => (
                &g[..p],
                Some(
                    g[p + 1..]
                        .iter()
                        .map(|t| t.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
            ),
            None => (g, None),
        };
        if decl.is_empty() {
            continue;
        }
        let (type_slice, name) = if decl.len() >= 2 && decl.last().unwrap().kind == TokKind::Ident {
            // Drop parameter direction modifiers (`out T Name`, `T& out Name`, ...).
            let mut head_end = decl.len() - 1;
            while head_end > 1
                && matches!(
                    decl[head_end - 1].text.as_str(),
                    "out" | "in" | "inout" | "const"
                )
            {
                head_end -= 1;
            }
            (&decl[..head_end], decl.last().unwrap().text.clone())
        } else {
            (decl, String::new())
        };
        let type_name = join_type_tokens(type_slice);
        params.push(ParsedParam {
            type_name,
            name,
            default_value,
        });
    }
    params
}

fn join_type_tokens(toks: &[Tok]) -> String {
    let mut out = String::new();
    for (i, t) in toks.iter().enumerate() {
        if i > 0
            && !matches!(t.kind, TokKind::Punct('<' | '>' | '&' | ','))
            && !matches!(toks[i - 1].kind, TokKind::Punct('<') | TokKind::DoubleColon)
            && t.kind != TokKind::DoubleColon
        {
            out.push(' ');
        }
        out.push_str(&t.text);
    }
    out.trim().to_owned()
}

/// Recognise a `default` / `access` member *declaration* such as
/// `default UHealthComponent HealthComp;` or `default FOnHealthChanged OnHealthChanged;`.
///
/// `default bReplicates = true;` and `access n"Value" = Health;` are initializers, not
/// members, and return `None` so the caller skips them.
fn try_parse_default_or_access_decl(
    tokens: &[Tok],
    i: usize,
    body_end: usize,
    comments: &[(u32, String)],
    pending_macro: Option<&(String, u32)>,
) -> Option<(ParsedProperty, usize)> {
    let mut scan = i;
    let mut angle = 0i32;
    while scan < body_end {
        match tokens[scan].kind {
            TokKind::Punct('<') => angle += 1,
            TokKind::Punct('>') if angle > 0 => angle -= 1,
            TokKind::Punct('(') if angle == 0 => {
                scan = skip_balanced(tokens, scan, '(', ')');
                continue;
            }
            TokKind::Punct('{') | TokKind::Punct(';') if angle == 0 => break,
            _ => {}
        }
        scan += 1;
    }
    let decl = &tokens[i + 1..scan.min(body_end)];
    if decl.is_empty() {
        return None;
    }
    let eq_pos = decl.iter().position(|t| t.kind == TokKind::Punct('='));
    let head = match eq_pos {
        Some(p) => &decl[..p],
        None => decl,
    };
    if head.len() != 2 || head[0].kind != TokKind::Ident || head[1].kind != TokKind::Ident {
        return None;
    }
    let type_name = head[0].text.clone();
    let name_tok = &head[1];
    if type_name
        .chars()
        .next()
        .is_none_or(|c| !c.is_ascii_uppercase())
    {
        return None;
    }
    let (macro_spec, macro_line) = match pending_macro {
        Some((spec, line)) => (Some(spec.clone()), *line),
        None => (None, tokens[i].span.start.line),
    };
    let end_idx = if scan < body_end && tokens[scan].kind == TokKind::Punct('{') {
        skip_balanced(tokens, scan, '{', '}')
    } else {
        scan
    };
    let last_idx = end_idx.saturating_sub(1).min(body_end - 1);
    if last_idx < i || last_idx >= tokens.len() {
        return None;
    }
    let end_span = tokens[last_idx].span.end;
    Some((
        ParsedProperty {
            name: name_tok.text.clone(),
            type_name,
            macro_spec,
            doc: find_doc_above(comments, macro_line),
            span: Span {
                start: tokens[i].span.start,
                end: end_span,
            },
            name_span: name_tok.span,
        },
        end_idx.max(i + 1),
    ))
}

fn parse_member_block(
    tokens: &[Tok],
    body_start: usize,
    body_end: usize,
    comments: &[(u32, String)],
    properties: &mut Vec<ParsedProperty>,
    methods: &mut Vec<ParsedMethod>,
) {
    let mut i = body_start;
    let mut pending_macro: Option<(String, u32)> = None;

    while i < body_end {
        let tok = &tokens[i];
        match &tok.kind {
            TokKind::Macro(_) => {
                let line = tok.span.start.line;
                let (spec, next_i) = capture_macro_spec(tokens, i);
                if let Some(s) = spec {
                    pending_macro = Some((s, line));
                }
                i = next_i;
                continue;
            }
            TokKind::Ident if tok.text == "default" || tok.text == "access" => {
                // Only skip the whole statement when this is actually a `default`/`access`
                // member initializer (`default bReplicates = true;`). A declaration such as
                // `default UHealthComponent HealthComp;` is a regular property.
                if let Some((spec, next_i)) = try_parse_default_or_access_decl(
                    tokens,
                    i,
                    body_end,
                    comments,
                    pending_macro.as_ref(),
                ) {
                    pending_macro = None;
                    properties.push(spec);
                    i = next_i;
                    continue;
                }
                pending_macro = None;
                while i < body_end && tokens[i].kind != TokKind::Punct(';') {
                    if tokens[i].kind == TokKind::Punct('{') {
                        i = skip_balanced(tokens, i, '{', '}');
                        break;
                    }
                    i += 1;
                }
                if i < body_end && tokens[i].kind == TokKind::Punct(';') {
                    i += 1;
                }
                continue;
            }
            TokKind::Ident if matches!(tok.text.as_str(), "public" | "protected" | "private") => {
                i += 1;
                if i < body_end && tokens[i].kind == TokKind::Punct(':') {
                    i += 1;
                }
                continue;
            }
            TokKind::Punct(';') => {
                pending_macro = None;
                i += 1;
                continue;
            }
            _ => {}
        }

        // Scan until `;` or `{` at depth 0 to classify method vs property.
        let stmt_start = i;
        let mut paren_pos: Option<usize> = None;
        let mut angle = 0i32;
        let mut scan = i;
        while scan < body_end {
            match tokens[scan].kind {
                TokKind::Punct('<') => angle += 1,
                TokKind::Punct('>') if angle > 0 => angle -= 1,
                TokKind::Punct('(') if angle == 0 => {
                    if paren_pos.is_none() {
                        paren_pos = Some(scan);
                    }
                    scan = skip_balanced(tokens, scan, '(', ')');
                    continue;
                }
                TokKind::Punct('{') | TokKind::Punct(';') if angle == 0 => break,
                _ => {}
            }
            scan += 1;
        }

        let macro_line = pending_macro
            .as_ref()
            .map(|(_, l)| *l)
            .unwrap_or(tokens[stmt_start].span.start.line);
        let doc = find_doc_above(comments, macro_line);
        let macro_spec = pending_macro.take().map(|(s, _)| s);

        // Is it a method? Check that `(` precedes any `=` and has an identifier right before `(`.
        let eq_before_paren = paren_pos.is_some_and(|pp| {
            tokens[stmt_start..pp]
                .iter()
                .any(|t| t.kind == TokKind::Punct('='))
        });

        if let Some(pp) = paren_pos
            && !eq_before_paren
            && pp > stmt_start
            && tokens[pp - 1].kind == TokKind::Ident
        {
            let paren_end = skip_balanced(tokens, pp, '(', ')');
            let paren_inner_end = group_inner_end(paren_end, pp);
            let paren_closed = group_closed(tokens, pp, '(', ')', paren_end);
            // A `(` that runs to the end of the input has no closing `)`; it is not a
            // declaration at all (e.g. a truncated `UCLASS(` at EOF).
            if !paren_closed {
                let next_i = (pp + 1).max(stmt_start + 1);
                i = next_i.min(body_end);
                if i <= stmt_start {
                    i = stmt_start + 1;
                }
                continue;
            }
            let name_tok = &tokens[pp - 1];
            let mut ret_tokens: Vec<Tok> = Vec::new();
            let mut is_mixin = false;
            let mut is_event = false;
            for t in &tokens[stmt_start..pp - 1] {
                match t.text.as_str() {
                    "mixin" => is_mixin = true,
                    "event" => is_event = true,
                    "public" | "protected" | "private" | "local" | "shared" => {}
                    _ => ret_tokens.push(t.clone()),
                }
            }
            let return_type = if ret_tokens.is_empty() {
                "void".to_owned()
            } else {
                join_type_tokens(&ret_tokens)
            };
            let params = parse_params(&tokens[pp + 1..paren_inner_end]);
            let post = &tokens[paren_end..scan.min(body_end)];
            let is_const = post.iter().any(|t| t.text == "const");
            let is_override = post.iter().any(|t| t.text == "override");

            let end_idx = if scan < body_end && tokens[scan].kind == TokKind::Punct('{') {
                skip_balanced(tokens, scan, '{', '}')
            } else if scan < body_end && tokens[scan].kind == TokKind::Punct(';') {
                scan + 1
            } else {
                scan
            };
            let last_idx = end_idx.saturating_sub(1).min(body_end - 1);
            let end_span = tokens
                .get(last_idx)
                .map(|t| t.span.end)
                .unwrap_or(name_tok.span.end);

            methods.push(ParsedMethod {
                name: name_tok.text.clone(),
                return_type,
                params,
                is_const,
                is_override,
                is_mixin,
                is_event,
                macro_spec,
                doc,
                span: Span {
                    start: tokens[stmt_start].span.start,
                    end: end_span,
                },
                name_span: name_tok.span,
            });
            i = end_idx.max(stmt_start + 1);
            continue;
        }

        // Otherwise, try parsing property declaration: `[modifiers] Type Name [= ...];`
        let end_idx = if scan < body_end && tokens[scan].kind == TokKind::Punct('{') {
            skip_balanced(tokens, scan, '{', '}')
        } else if scan < body_end && tokens[scan].kind == TokKind::Punct(';') {
            scan + 1
        } else {
            scan
        };

        let decl_slice = &tokens[stmt_start..scan.min(body_end)];
        let eq_pos = decl_slice
            .iter()
            .position(|t| t.kind == TokKind::Punct('='));
        let head = match eq_pos {
            Some(p) => &decl_slice[..p],
            None => decl_slice,
        };
        let filtered: Vec<Tok> = head
            .iter()
            .filter(|t| {
                !matches!(
                    t.text.as_str(),
                    "public" | "protected" | "private" | "const" | "property"
                )
            })
            .cloned()
            .collect();
        if filtered.len() >= 2 && filtered.last().unwrap().kind == TokKind::Ident {
            let name_tok = filtered.last().unwrap();
            let type_name = join_type_tokens(&filtered[..filtered.len() - 1]);
            if !type_name.is_empty() && !matches!(name_tok.text.as_str(), "return" | "if" | "else")
            {
                let last_idx = end_idx.saturating_sub(1).min(body_end - 1);
                let end_span = tokens
                    .get(last_idx)
                    .map(|t| t.span.end)
                    .unwrap_or(name_tok.span.end);
                properties.push(ParsedProperty {
                    name: name_tok.text.clone(),
                    type_name,
                    macro_spec,
                    doc,
                    span: Span {
                        start: tokens[stmt_start].span.start,
                        end: end_span,
                    },
                    name_span: name_tok.span,
                });
            }
        }
        i = end_idx.max(stmt_start + 1);
    }
}

/// Parse an Unreal AngelScript source buffer into a `ParsedModule`.
pub fn parse_module(uri: &str, path: &str, src: &str) -> ParsedModule {
    let (tokens, comments, diagnostics) = tokenize(src);
    let mut module = ParsedModule {
        uri: uri.to_owned(),
        path: path.to_owned(),
        diagnostics,
        ..Default::default()
    };

    for t in &tokens {
        if t.kind == TokKind::Ident {
            module.identifiers.push(TokenOccur {
                text: t.text.clone(),
                span: t.span,
            });
        }
    }

    parse_scope(&tokens, 0, tokens.len(), &comments, None, &mut module);
    module
}

fn parse_scope(
    tokens: &[Tok],
    start: usize,
    end: usize,
    comments: &[(u32, String)],
    current_ns: Option<&str>,
    module: &mut ParsedModule,
) {
    let mut i = start;
    let mut pending_macro: Option<(String, u32)> = None;

    while i < end {
        let tok = &tokens[i];

        // UE macro
        if matches!(tok.kind, TokKind::Macro(_)) {
            let line = tok.span.start.line;
            let (spec, next_i) = capture_macro_spec(tokens, i);
            if let Some(s) = spec {
                pending_macro = Some((s, line));
            }
            i = next_i;
            continue;
        }

        // `import Foo.Bar;`
        if tok.kind == TokKind::Ident && tok.text == "import" {
            pending_macro = None;
            let mut j = i + 1;
            let mut name = String::new();
            while j < end && tokens[j].kind != TokKind::Punct(';') {
                name.push_str(&tokens[j].text);
                j += 1;
            }
            if !name.is_empty() {
                module.imports.push(name);
            }
            i = (j + 1).min(end);
            continue;
        }

        // `namespace Foo { ... }`
        if tok.kind == TokKind::Ident && tok.text == "namespace" && i + 1 < end {
            pending_macro = None;
            let name_tok = &tokens[i + 1];
            let mut j = i + 2;
            while j < end && tokens[j].kind != TokKind::Punct('{') {
                j += 1;
            }
            if j < end {
                let block_end = skip_balanced(tokens, j, '{', '}');
                let full_ns = match current_ns {
                    Some(p) => format!("{p}::{}", name_tok.text),
                    None => name_tok.text.clone(),
                };
                let ns_end_token = block_end.saturating_sub(1).min(end - 1).max(i);
                let inner_start = (j + 1).min(end);
                let inner_end = if block_end > j + 1 && block_end <= end {
                    block_end - 1
                } else {
                    inner_start
                };
                module.types.push(ParsedType {
                    name: full_ns.clone(),
                    kind: TypeKind::Namespace,
                    super_type: None,
                    namespace: current_ns.map(str::to_owned),
                    macro_spec: None,
                    doc: find_doc_above(comments, tok.span.start.line),
                    span: Span {
                        start: tok.span.start,
                        end: tokens[ns_end_token].span.end,
                    },
                    name_span: name_tok.span,
                    properties: Vec::new(),
                    methods: Vec::new(),
                    enum_values: Vec::new(),
                });
                parse_scope(
                    tokens,
                    inner_start,
                    inner_end,
                    comments,
                    Some(&full_ns),
                    module,
                );
                i = block_end;
                continue;
            }
        }

        // `class` / `struct` / `enum` / `interface`
        if tok.kind == TokKind::Ident
            && matches!(tok.text.as_str(), "class" | "struct" | "enum" | "interface")
            && i + 1 < end
            && tokens[i + 1].kind == TokKind::Ident
        {
            let kind = match tok.text.as_str() {
                "class" => TypeKind::Class,
                "struct" => TypeKind::Struct,
                "enum" => TypeKind::Enum,
                _ => TypeKind::Interface,
            };
            let name_tok = &tokens[i + 1];
            let mut j = i + 2;
            let mut super_type = None;
            if j < end && tokens[j].kind == TokKind::Punct(':') {
                j += 1;
                let mut sup = Vec::new();
                while j < end
                    && !matches!(tokens[j].kind, TokKind::Punct('{') | TokKind::Punct(';'))
                {
                    if tokens[j].kind != TokKind::Punct(',') {
                        sup.push(tokens[j].clone());
                    } else {
                        break;
                    }
                    j += 1;
                }
                let s = join_type_tokens(&sup);
                if !s.is_empty() {
                    super_type = Some(s);
                }
                // Multi-inheritance (`class A : B, C`) keeps only the first base type.
                while j < end
                    && !matches!(tokens[j].kind, TokKind::Punct('{') | TokKind::Punct(';'))
                {
                    j += 1;
                }
            } else {
                // `class AFoo : namespace::ABar { ... }`
                while j < end
                    && !matches!(tokens[j].kind, TokKind::Punct('{') | TokKind::Punct(';'))
                {
                    j += 1;
                }
            }

            let macro_line = pending_macro
                .as_ref()
                .map(|(_, l)| *l)
                .unwrap_or(tok.span.start.line);
            let doc = find_doc_above(comments, macro_line);
            let macro_spec = pending_macro.take().map(|(s, _)| s);

            if j < end && tokens[j].kind == TokKind::Punct('{') {
                let block_end = skip_balanced(tokens, j, '{', '}');
                let inner_start = (j + 1).min(end);
                let inner_end = if block_end > j + 1 && block_end <= end {
                    block_end - 1
                } else {
                    inner_start
                };
                let mut properties = Vec::new();
                let mut methods = Vec::new();
                let mut enum_values = Vec::new();

                if kind == TypeKind::Enum {
                    let mut k = inner_start;
                    while k < inner_end {
                        if matches!(tokens[k].kind, TokKind::Macro(_)) {
                            let (_, nxt) = capture_macro_spec(tokens, k);
                            k = nxt.max(k + 1);
                            continue;
                        }
                        if tokens[k].kind == TokKind::Ident {
                            enum_values.push((tokens[k].text.clone(), tokens[k].span));
                            // Skip an explicit value (`Fire = 1`) up to the next enumerator.
                            while k < inner_end && tokens[k].kind != TokKind::Punct(',') {
                                if tokens[k].kind == TokKind::Punct('{') {
                                    k = skip_balanced(tokens, k, '{', '}');
                                    break;
                                }
                                k += 1;
                            }
                        }
                        k += 1;
                    }
                } else {
                    parse_member_block(
                        tokens,
                        inner_start,
                        inner_end,
                        comments,
                        &mut properties,
                        &mut methods,
                    );
                }

                let mut next_i = block_end;
                if next_i < end && tokens[next_i].kind == TokKind::Punct(';') {
                    next_i += 1;
                }
                let type_end_token = next_i.saturating_sub(1).min(end - 1).max(i);
                module.types.push(ParsedType {
                    name: name_tok.text.clone(),
                    kind,
                    super_type,
                    namespace: current_ns.map(str::to_owned),
                    macro_spec,
                    doc,
                    span: Span {
                        start: tok.span.start,
                        end: tokens[type_end_token].span.end,
                    },
                    name_span: name_tok.span,
                    properties,
                    methods,
                    enum_values,
                });
                i = next_i;
                continue;
            }
        }

        // Top-level / namespace-level function, mixin, event, or global variable
        if tok.kind == TokKind::Punct(';') {
            pending_macro = None;
            i += 1;
            continue;
        }
        let stmt_start = i;
        let mut scan = i;
        let mut angle = 0i32;
        while scan < end {
            match tokens[scan].kind {
                TokKind::Punct('<') => angle += 1,
                TokKind::Punct('>') if angle > 0 => angle -= 1,
                TokKind::Punct('(') if angle == 0 => {
                    scan = skip_balanced(tokens, scan, '(', ')');
                    continue;
                }
                TokKind::Punct('{') | TokKind::Punct(';') if angle == 0 => break,
                _ => {}
            }
            scan += 1;
        }
        let end_idx = if scan < end && tokens[scan].kind == TokKind::Punct('{') {
            skip_balanced(tokens, scan, '{', '}')
        } else if scan < end && tokens[scan].kind == TokKind::Punct(';') {
            scan + 1
        } else {
            (scan + 1).min(end)
        };

        let mut tmp_props = Vec::new();
        let mut tmp_funcs = Vec::new();
        // Temporarily attach pending macro by scanning just this single statement.
        let mut single_slice_start = stmt_start;
        let saved_macro = pending_macro.take();
        parse_member_block(
            tokens,
            single_slice_start,
            end_idx,
            comments,
            &mut tmp_props,
            &mut tmp_funcs,
        );
        if let Some((spec, _)) = saved_macro {
            for f in &mut tmp_funcs {
                if f.macro_spec.is_none() {
                    f.macro_spec = Some(spec.clone());
                }
            }
            for p in &mut tmp_props {
                if p.macro_spec.is_none() {
                    p.macro_spec = Some(spec.clone());
                }
            }
        }
        let _ = &mut single_slice_start;
        module.functions.extend(tmp_funcs);
        module.globals.extend(tmp_props);
        i = end_idx.max(stmt_start + 1);
    }
}

/// Represents a member-access operator under the cursor: the receiver identifier on
/// the left and whether it was `::` (`is_ns == true`) or `.`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberAccessOp {
    Dot,
    DoubleColon,
}

/// Receiver chain `r1.r2.r3` (or `r1::r2`) ending at the operator that is directly under
/// the cursor, e.g. `SpawnedHero.HealthComp.|` -> `["SpawnedHero", "HealthComp"]`.
/// `a.Get().b.` -> `["a", "b"]` (`()` and its arguments are skipped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberAccessChain {
    pub receivers: Vec<String>,
    pub op: MemberAccessOp,
    /// Char index where the cursor/token begins (the member name being completed).
    pub cursor_start: u32,
    /// True when a member name follows the operator (`HealthComp.Ap|`); false when the
    /// cursor sits directly after the operator (`HealthComp.|`).
    pub has_member_token: bool,
}

/// Range passed to [`member_access_chain_in`]: completion passes the whole operator /
/// identifier token under the cursor (`col..col`); hover and definition pass the token
/// span (`start..end`) so the cursor anywhere inside `HealthComp` resolves the same chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessCursor {
    pub start: u32,
    pub end: u32,
}

impl AccessCursor {
    pub fn at(col: u32) -> Self {
        Self {
            start: col,
            end: col,
        }
    }
    pub fn span(start: u32, end: u32) -> Self {
        Self { start, end }
    }
}

/// Scan backwards for a member-access operator left of the cursor/token span.
/// See [`member_access_chain_in`].
pub fn member_access_chain_at(line: &str, col: u32) -> Option<MemberAccessChain> {
    member_access_chain_in(line, AccessCursor::at(col))
}

/// Receiver chain ending at the operator before `cursor.start` on `line`, e.g.
/// `SpawnedHero.HealthComp.|` -> `["SpawnedHero", "HealthComp"]`; `a.Get().b.` -> `["a", "b"]`.
pub fn member_access_chain_in(line: &str, cursor: AccessCursor) -> Option<MemberAccessChain> {
    let chars: Vec<char> = line.chars().collect();
    let start = (cursor.start as usize).min(chars.len());
    let end = (cursor.end as usize).max(start).min(chars.len());
    // Trim the token down to its leading identifier: `HealthComp.App` -> `HealthComp`.
    let mut c = start;
    let token_end = end;
    while c < token_end && (chars[c].is_ascii_alphanumeric() || chars[c] == '_') {
        c += 1;
    }
    let mut receivers: Vec<String> = Vec::new();
    let mut op: Option<MemberAccessOp> = None;
    let mut pos = c;
    for _ in 0..8 {
        let mut prev = pos;
        while prev > 0 && chars[prev - 1].is_whitespace() {
            prev -= 1;
        }
        let (this_op, r_end_raw) = if prev >= 2 && chars[prev - 1] == ':' && chars[prev - 2] == ':'
        {
            (MemberAccessOp::DoubleColon, prev - 2)
        } else if prev >= 1 && chars[prev - 1] == '.' {
            (MemberAccessOp::Dot, prev - 1)
        } else {
            break;
        };
        // Only *immediately adjacent* operators chain: `a.b.c` has no gap between `b` and
        // the next `.`; text between them (`a.b; x.c` or `a.b x . c`) starts a new chain.
        if !receivers.is_empty() && (r_end_raw as isize - pos as isize).abs() > 1 {
            break;
        }
        let mut r_end = r_end_raw;
        while r_end > 0 && chars[r_end - 1].is_whitespace() {
            r_end -= 1;
        }
        // Handle `GetActor().` -> skip over the balanced call argument list.
        if r_end > 0 && chars[r_end - 1] == ')' {
            let mut depth = 0i32;
            let mut j = r_end;
            while j > 0 {
                j -= 1;
                if chars[j] == ')' {
                    depth += 1;
                } else if chars[j] == '(' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            r_end = j;
            while r_end > 0 && chars[r_end - 1].is_whitespace() {
                r_end -= 1;
            }
        }
        let mut r_start = r_end;
        while r_start > 0
            && (chars[r_start - 1].is_ascii_alphanumeric() || chars[r_start - 1] == '_')
        {
            r_start -= 1;
        }
        let recv: String = chars[r_start..r_end].iter().collect();
        if recv.is_empty() {
            break;
        }
        if op.is_none() {
            op = Some(this_op);
        }
        receivers.push(recv);
        pos = r_start;
    }
    // `a.b.` scans b first then a -> reverse to source order.
    receivers.reverse();
    let has_member_token = start < end;
    match op {
        Some(op) if !receivers.is_empty() => Some(MemberAccessChain {
            receivers,
            op,
            cursor_start: start as u32,
            has_member_token,
        }),
        _ => None,
    }
}

/// Start/end char columns of the identifier token under `col` on `line` (the token may
/// be to the left of `col`, e.g. `EDamageElement.Fire|`, or straddle it).
pub fn ident_span_at(line: &str, col: u32) -> (u32, u32) {
    let chars: Vec<char> = line.chars().collect();
    let c = (col as usize).min(chars.len());
    let mut start = c;
    while start > 0 && (chars[start - 1].is_ascii_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    let mut end = c;
    while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
        end += 1;
    }
    // Cursor right after the identifier (`Fire|`) -> end stays at cursor.
    (start as u32, end as u32)
}

/// Find the identifier token under `(line, col)` and optional receiver before `.` or `::`.
pub fn word_context_at(src: &str, line: u32, col: u32) -> (String, Option<String>, bool) {
    let Some(line_str) = src.lines().nth(line as usize) else {
        return (String::new(), None, false);
    };
    let chars: Vec<char> = line_str.chars().collect();
    let c = (col as usize).min(chars.len());

    let mut start = c;
    while start > 0 && (chars[start - 1].is_ascii_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    let mut end = c;
    if c >= chars.len() || !(chars[c].is_ascii_alphanumeric() || chars[c] == '_') {
        // Cursor at / past the end of the word: keep the word start..c.
    } else {
        while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
            end += 1;
        }
    }
    let word: String = chars[start..end].iter().collect();

    // Check preceding `.` or `::`
    let mut prev = start;
    while prev > 0 && chars[prev - 1].is_whitespace() {
        prev -= 1;
    }
    if prev >= 1 && chars[prev - 1] == '.' {
        let mut r_end = prev - 1;
        while r_end > 0 && chars[r_end - 1].is_whitespace() {
            r_end -= 1;
        }
        // Handle `GetActor().` -> strip `(...)`
        if r_end > 0 && chars[r_end - 1] == ')' {
            let mut depth = 0i32;
            let mut j = r_end;
            while j > 0 {
                j -= 1;
                if chars[j] == ')' {
                    depth += 1;
                } else if chars[j] == '(' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            r_end = j;
            while r_end > 0 && chars[r_end - 1].is_whitespace() {
                r_end -= 1;
            }
        }
        let mut r_start = r_end;
        while r_start > 0
            && (chars[r_start - 1].is_ascii_alphanumeric() || chars[r_start - 1] == '_')
        {
            r_start -= 1;
        }
        let recv: String = chars[r_start..r_end].iter().collect();
        return (word, (!recv.is_empty()).then_some(recv), false);
    }
    if prev >= 2 && chars[prev - 1] == ':' && chars[prev - 2] == ':' {
        let mut r_end = prev - 2;
        while r_end > 0 && chars[r_end - 1].is_whitespace() {
            r_end -= 1;
        }
        let mut r_start = r_end;
        while r_start > 0
            && (chars[r_start - 1].is_ascii_alphanumeric() || chars[r_start - 1] == '_')
        {
            r_start -= 1;
        }
        let ns: String = chars[r_start..r_end].iter().collect();
        return (word, (!ns.is_empty()).then_some(ns), true);
    }

    (word, None, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_constructs_at_eof_never_panic() {
        let cases = [
            "",
            "UCLASS(",
            "\nUCLASS(",
            "UCLASS(\n",
            "UCLASS(",
            "USTRUCT(",
            "UENUM(",
            "UPROPERTY(EditAnywhere",
            "UFUNCTION(BlueprintCallable, Category = \"Hero",
            "UMETA(",
            "class Foo {",
            "class Foo {\n    UPROPERTY(",
            "struct FBar : public FBase {",
            "enum EBaz {",
            "\"",
            "\"unterminated",
            "'",
            "/*",
            "// trailing comment",
            "#define X",
            "#",
            "void Foo(",
            "void Foo(int A, ",
            "class A : B : C",
            "namespace N {",
            "namespace {",
            "UCLASS() class A { void M() { if ( ) { }",
            "UCLASS() class A { void M() { A.",
            "UCLASS() class A {",
            "UCLASS() class A\n{\n    void M(\n",
            "UCLASS() class A { void M() { \"",
            "(){ ",
            "((((((",
            "[[[[[",
            "<<<<<<",
            ">>>>>>",
            "default",
            "default UHealthComponent",
            "default (",
            "UPROPERTY(EditAnywhere, meta=(ClampMin = \"0",
            "    UPROPERTY(",
            "}",
            ")]};",
            "UCLASS()\nclass A\n{\n    void M()\n    {\n        int X = 1;\n",
        ];
        for src in cases {
            // Must never panic on malformed / truncated input.
            let m = parse_module("file:///Broken.as", "/Broken.as", src);
            let _ = m.identifiers.len();
            let _ = m.types.len();
            let _ = m.functions.len();
        }
    }

    #[test]
    fn unclosed_delimiters_still_report_diagnostics() {
        for src in ["UCLASS(", "class Foo {", "UPROPERTY(EditAnywhere", "\""] {
            let m = parse_module("file:///Broken.as", "/Broken.as", src);
            assert!(
                !m.diagnostics.is_empty(),
                "expected a diagnostic for {src:?}, got none"
            );
        }
    }

    #[test]
    fn parses_uclass_ustruct_uenum_mixin_and_diagnostics() {
        let sample = r#"
import Gameplay.Weapons;

/// Player combat actor
UCLASS()
class AHeroActor : AActor
{
    /// Current HP
    UPROPERTY(EditAnywhere, BlueprintReadWrite)
    float Health = 100.0f;

    default bReplicates = true;

    /// Triggered on start
    UFUNCTION(BlueprintOverride)
    void BeginPlay()
    {
        Log(f"Hero HP = {Health}");
    }

    UFUNCTION(BlueprintCallable)
    float TakeDamage(float Amount, bool bCritical = false) const
    {
        return Health - Amount;
    }
};

UENUM()
enum EHeroState
{
    Idle,
    Attacking
};

mixin void HealFull(AHeroActor Target)
{
    Target.Health = 100.0f;
}
"#;
        let m = parse_module("file:///Script/Hero.as", "/Script/Hero.as", sample);
        assert!(m.diagnostics.is_empty(), "diags: {:?}", m.diagnostics);
        assert_eq!(m.imports, vec!["Gameplay.Weapons"]);
        assert_eq!(m.types.len(), 2);
        let hero = &m.types[0];
        assert_eq!(hero.name, "AHeroActor");
        assert_eq!(hero.super_type.as_deref(), Some("AActor"));
        assert_eq!(hero.doc.as_deref(), Some("Player combat actor"));
        assert_eq!(hero.properties.len(), 1);
        assert_eq!(hero.properties[0].name, "Health");
        assert_eq!(hero.properties[0].type_name, "float");
        assert_eq!(hero.methods.len(), 2);
        assert_eq!(hero.methods[1].name, "TakeDamage");
        assert_eq!(hero.methods[1].params.len(), 2);
        assert!(hero.methods[1].is_const);

        let st = &m.types[1];
        assert_eq!(st.kind, TypeKind::Enum);
        assert_eq!(st.enum_values.len(), 2);

        assert_eq!(m.functions.len(), 1);
        assert!(m.functions[0].is_mixin);
        assert_eq!(m.functions[0].name, "HealFull");
    }

    #[test]
    fn reports_unclosed_brace_diagnostic() {
        let broken = "class ABroken {\n    int X;\n";
        let m = parse_module("file:///Broken.as", "/Broken.as", broken);
        assert!(!m.diagnostics.is_empty());
    }
}
