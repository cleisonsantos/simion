//! Markdown ⇄ blocks, plus the inline formatter used while editing.
//!
//! The editor is markdown-native: block text keeps its inline markers
//! (`**bold**`, `` `code` ``…) and the editor renders them as real inline
//! styles, hiding the markers unless the caret is inside them.

use std::ops::Range;

use crate::model::{Block, BlockKind};

// ---------------------------------------------------------------------------
// Character / byte helpers
// ---------------------------------------------------------------------------

pub fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

#[allow(dead_code)]
pub fn byte_to_char(text: &str, byte_index: usize) -> usize {
    text[..byte_index.min(text.len())].chars().count()
}

// ---------------------------------------------------------------------------
// Inline parsing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
}

impl InlineStyle {
    fn and(self, other: Self) -> Self {
        Self {
            bold: self.bold || other.bold,
            italic: self.italic || other.italic,
            strike: self.strike || other.strike,
            code: self.code || other.code,
            link: self.link || other.link,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InlinePiece {
    pub range: Range<usize>,
    pub style: InlineStyle,
    /// Marker characters (e.g. the `**`) are rendered only when the caret is near them.
    pub marker: bool,
    pub group: usize,
    pub group_range: Range<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct InlineLayout {
    pub pieces: Vec<InlinePiece>,
    /// Clickable link ranges (content only) with their target.
    pub links: Vec<(Range<usize>, String)>,
    /// Ranges of inline emphasis (content only), used by the formatting toolbar.
    pub styles: Vec<(Range<usize>, InlineStyle)>,
}

pub fn parse_inline(text: &str) -> InlineLayout {
    let mut layout = InlineLayout::default();
    let mut group = 0;
    parse_segment(
        text,
        0,
        text.len(),
        InlineStyle::default(),
        &mut group,
        &mut layout,
    );
    layout
}

fn parse_segment(
    text: &str,
    start: usize,
    end: usize,
    style: InlineStyle,
    group: &mut usize,
    out: &mut InlineLayout,
) {
    if start >= end {
        return;
    }
    let mut i = start;
    let mut run = start;

    while i < end {
        let rest = &text[i..end];

        // Escaped marker characters: hide the backslash, keep the character.
        if rest.starts_with('\\') {
            let mut chars = rest.chars();
            chars.next();
            if let Some(next) = chars.next() {
                if is_marker_char(next) {
                    push_plain(out, run, i, style);
                    push_piece(out, i..i + 1, style, true, usize::MAX, 0..0);
                    i += 1;
                    run = i;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        // `inline code`
        if rest.starts_with('`') {
            if let Some(rel) = text[i + 1..end].find('`') {
                let close = i + 1 + rel;
                if close > i + 1 {
                    push_plain(out, run, i, style);
                    *group += 1;
                    let g = *group;
                    let gr = i..close + 1;
                    push_piece(out, i..i + 1, style, true, g, gr.clone());
                    let code_style = InlineStyle {
                        code: true,
                        ..style
                    };
                    push_piece(out, i + 1..close, code_style, false, 0, 0..0);
                    out.styles.push((i + 1..close, code_style));
                    push_piece(out, close..close + 1, style, true, g, gr);
                    i = close + 1;
                    run = i;
                    continue;
                }
            }
        }

        // [text](url)
        if rest.starts_with('[') {
            if let Some((content_end, url_end, url)) = parse_link(text, i, end) {
                push_plain(out, run, i, style);
                *group += 1;
                let g = *group;
                let gr = i..url_end;
                push_piece(out, i..i + 1, style, true, g, gr.clone());
                let link_style = InlineStyle {
                    link: true,
                    ..style
                };
                parse_segment(text, i + 1, content_end, link_style, group, out);
                out.styles.push((i + 1..content_end, link_style));
                push_piece(out, content_end..url_end, style, true, g, gr);
                out.links.push((i + 1..content_end, url));
                i = url_end;
                run = i;
                continue;
            }
        }

        // Emphasis markers.
        let mut matched = false;
        for (marker, delta, word_boundary) in EMPHASIS {
            if !rest.starts_with(marker) {
                continue;
            }
            if word_boundary && !open_boundary_ok(text, i, marker.len()) {
                continue;
            }
            if let Some(close) = find_close(text, i + marker.len(), end, marker, word_boundary) {
                if close == i + marker.len() {
                    continue;
                }
                push_plain(out, run, i, style);
                *group += 1;
                let g = *group;
                let gr = i..close + marker.len();
                push_piece(out, i..i + marker.len(), style, true, g, gr.clone());
                let inner = style.and(delta);
                parse_segment(text, i + marker.len(), close, inner, group, out);
                out.styles.push((i + marker.len()..close, inner));
                push_piece(out, close..close + marker.len(), style, true, g, gr);
                i = close + marker.len();
                run = i;
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }

        let ch = text[i..end].chars().next().unwrap_or('\n');
        i += ch.len_utf8();
    }

    push_plain(out, run, end, style);
}

const EMPHASIS: [(&str, InlineStyle, bool); 5] = [
    (
        "**",
        InlineStyle {
            bold: true,
            italic: false,
            strike: false,
            code: false,
            link: false,
        },
        false,
    ),
    (
        "__",
        InlineStyle {
            bold: true,
            italic: false,
            strike: false,
            code: false,
            link: false,
        },
        true,
    ),
    (
        "~~",
        InlineStyle {
            bold: false,
            italic: false,
            strike: true,
            code: false,
            link: false,
        },
        false,
    ),
    (
        "*",
        InlineStyle {
            bold: false,
            italic: true,
            strike: false,
            code: false,
            link: false,
        },
        false,
    ),
    (
        "_",
        InlineStyle {
            bold: false,
            italic: true,
            strike: false,
            code: false,
            link: false,
        },
        true,
    ),
];

fn is_marker_char(c: char) -> bool {
    matches!(c, '*' | '_' | '`' | '~' | '[' | ']' | '\\')
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

fn open_boundary_ok(text: &str, open: usize, marker_len: usize) -> bool {
    let before = text[..open].chars().next_back();
    let after = text[open + marker_len..].chars().next();
    before.is_none_or(|c| !is_word(c)) && after.is_some_and(|c| !c.is_whitespace())
}

fn close_boundary_ok(text: &str, close: usize, marker_len: usize) -> bool {
    let before = text[..close].chars().next_back();
    let after = text[close + marker_len..].chars().next();
    before.is_some_and(|c| !c.is_whitespace()) && after.is_none_or(|c| !is_word(c))
}

fn find_close(
    text: &str,
    from: usize,
    end: usize,
    marker: &str,
    word_boundary: bool,
) -> Option<usize> {
    let marker_char = marker.chars().next()?;
    let marker_len = marker.len();
    let mut i = from;
    while i < end {
        if text[i..end].starts_with(marker) {
            // Prefer the rightmost alignment inside a run of marker characters,
            // so that `**a *b***` closes the italic before the bold.
            let mut run_end = i + marker_len;
            while run_end < end && text[run_end..end].starts_with(marker_char) {
                run_end += marker_char.len_utf8();
            }
            let candidate = run_end - marker_len;
            let escaped = candidate > 0 && text[..candidate].ends_with('\\');
            let boundary_ok = !word_boundary || close_boundary_ok(text, candidate, marker_len);
            if candidate > from && !escaped && candidate + marker_len <= end && boundary_ok {
                return Some(candidate);
            }
            i = run_end;
            continue;
        }
        let ch = text[i..end].chars().next()?;
        i += ch.len_utf8();
    }
    None
}

fn parse_link(text: &str, open: usize, end: usize) -> Option<(usize, usize, String)> {
    let mut i = open + 1;
    let close_text = loop {
        if i >= end {
            return None;
        }
        let ch = text[i..end].chars().next()?;
        if ch == '\\' {
            i += 1;
            if i < end {
                i += text[i..end].chars().next()?.len_utf8();
            }
            continue;
        }
        if ch == ']' {
            break i;
        }
        i += ch.len_utf8();
    };
    if !text[close_text + 1..end].starts_with('(') {
        return None;
    }
    let url_start = close_text + 2;
    let mut j = url_start;
    while j < end {
        let ch = text[j..end].chars().next()?;
        if ch == ')' {
            let url = text[url_start..j].trim().to_string();
            if url.is_empty() {
                return None;
            }
            return Some((close_text, j + 1, url));
        }
        if ch == '\n' {
            return None;
        }
        j += ch.len_utf8();
    }
    None
}

fn push_plain(out: &mut InlineLayout, start: usize, end: usize, style: InlineStyle) {
    if start < end {
        push_piece(out, start..end, style, false, 0, 0..0);
    }
}

fn push_piece(
    out: &mut InlineLayout,
    range: Range<usize>,
    style: InlineStyle,
    marker: bool,
    group: usize,
    group_range: Range<usize>,
) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = out.pieces.last_mut() {
        if last.range.end == range.start
            && last.style == style
            && last.marker == marker
            && last.group == group
            && last.group_range == group_range
        {
            last.range.end = range.end;
            return;
        }
    }
    out.pieces.push(InlinePiece {
        range,
        style,
        marker,
        group,
        group_range,
    });
}

// ---------------------------------------------------------------------------
// Inline formatting commands (Ctrl+B and friends)
// ---------------------------------------------------------------------------

/// Wrap or unwrap `sel` (character indices) with `marker`.
/// Returns the new text and the new character selection.
pub fn toggle_wrap(text: &str, sel: (usize, usize), marker: &str) -> (String, (usize, usize)) {
    let chars = text.chars().count();
    let a = sel.0.min(chars);
    let b = sel.1.min(chars).max(a);
    let m = marker.chars().count();
    let bs = char_to_byte(text, a);
    let be = char_to_byte(text, b);

    if a == b {
        let mut out = String::with_capacity(text.len() + marker.len() * 2);
        out.push_str(&text[..bs]);
        out.push_str(marker);
        out.push_str(marker);
        out.push_str(&text[bs..]);
        return (out, (a + m, a + m));
    }

    // Already wrapped from the outside: **|text|**
    if bs >= marker.len()
        && be + marker.len() <= text.len()
        && text.is_char_boundary(bs - marker.len())
        && text[..bs].ends_with(marker)
        && text[be..].starts_with(marker)
    {
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..bs - marker.len()]);
        out.push_str(&text[bs..be]);
        out.push_str(&text[be + marker.len()..]);
        return (out, (a - m, b - m));
    }

    // The selection itself includes the markers: |**text**|
    if b - a >= 2 * m && text[bs..].starts_with(marker) && text[..be].ends_with(marker) {
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..bs]);
        out.push_str(&text[bs + marker.len()..be - marker.len()]);
        out.push_str(&text[be..]);
        return (out, (a, b - 2 * m));
    }

    let mut out = String::with_capacity(text.len() + marker.len() * 2);
    out.push_str(&text[..bs]);
    out.push_str(marker);
    out.push_str(&text[bs..be]);
    out.push_str(marker);
    out.push_str(&text[be..]);
    (out, (a + m, b + m))
}

pub fn wrap_link(text: &str, sel: (usize, usize), url: &str) -> (String, (usize, usize)) {
    let chars = text.chars().count();
    let a = sel.0.min(chars);
    let b = sel.1.min(chars).max(a);
    let bs = char_to_byte(text, a);
    let be = char_to_byte(text, b);
    let label = if a == b { "texto" } else { &text[bs..be] };

    let mut out = String::with_capacity(text.len() + label.len() + url.len() + 4);
    out.push_str(&text[..bs]);
    out.push('[');
    let label_start = a + 1;
    out.push_str(label);
    out.push_str("](");
    let url_start = label_start + label.chars().count() + 2;
    out.push_str(url);
    out.push(')');
    out.push_str(&text[be..]);

    (out, (url_start, url_start + url.chars().count()))
}

// ---------------------------------------------------------------------------
// Markdown → blocks
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockDraft {
    pub kind: BlockKind,
    pub text: String,
    pub checked: bool,
    pub indent: u8,
    pub lang: String,
    pub emoji: String,
}

impl BlockDraft {
    pub fn into_block(self, id: u64) -> Block {
        Block {
            id,
            kind: self.kind,
            text: self.text,
            checked: self.checked,
            indent: self.indent,
            lang: self.lang,
            emoji: self.emoji,
        }
    }
}

/// Heuristic: should a pasted string become blocks instead of landing as plain
/// text in the focused block? Mirrors Notion: any Markdown-ish content becomes
/// blocks, even a single heading line.
#[allow(dead_code)]
pub fn looks_like_markdown(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    if text.contains('\n') {
        return true;
    }
    line_starts_a_block(text) || parse_block_line(text).is_some()
}

fn line_starts_a_block(line: &str) -> bool {
    let line = line.trim_start();
    let hashes = line.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) {
        let rest = &line[hashes..];
        // "# Titulo", "## Titulo" ou o que o Notion escreve ao copiar: "## Titulo ##".
        if rest.starts_with(' ') && !rest.trim().is_empty() {
            return true;
        }
    }
    if line.starts_with("- ")
        || line.starts_with("* ")
        || line.starts_with("+ ")
        || line.starts_with("> ")
        || line.starts_with("```")
        || line.starts_with("~~~")
        || line == "---"
        || line == "***"
        || line == "___"
    {
        return true;
    }
    if line.starts_with("- [") || line.starts_with("* [") {
        return true;
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && (line[digits..].starts_with(". ") || line[digits..].starts_with(") "))
}

/// Fecha o formato ATX no estilo do Notion: qualquer `#` sobrando no fim de um
/// título é marcador, não conteúdo (`## Titulo ##` -> `Titulo`).
fn strip_closing_hashes(text: &str) -> &str {
    let trimmed = text.trim_end();
    let without = trimmed.trim_end_matches('#');
    if without.len() == trimmed.len() {
        return trimmed;
    }
    if without.is_empty() || without.ends_with(' ') {
        without.trim_end()
    } else {
        trimmed
    }
}

fn split_indent(line: &str) -> (u8, &str) {
    let mut spaces = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => spaces += 1,
            '\t' => spaces += 4,
            _ => break,
        }
    }
    let indent = (spaces / 2).min(6) as u8;
    let trimmed = line.trim_start_matches([' ', '\t']);
    (indent, trimmed)
}

fn parse_todo(content: &str) -> Option<(bool, String)> {
    let rest = content
        .strip_prefix("- ")
        .or_else(|| content.strip_prefix("* "))
        .or_else(|| content.strip_prefix("+ "))?;
    let rest = rest.strip_prefix('[')?;
    let mut chars = rest.chars();
    let mark = chars.next()?;
    let after = chars.as_str();
    match mark {
        ']' => Some((false, after.strip_prefix(' ').unwrap_or(after).to_string())),
        ' ' | 'x' | 'X' => {
            let after = after
                .strip_prefix("] ")
                .or_else(|| after.strip_prefix(']'))?;
            Some((mark != ' ', after.to_string()))
        }
        _ => None,
    }
}

fn parse_numbered(content: &str) -> Option<String> {
    let digits = content.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &content[digits..];
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some(rest.to_string())
}

fn parse_block_line(line: &str) -> Option<(BlockKind, String)> {
    let (indent, content) = split_indent(line);
    let _ = indent;
    let content = content.trim_end();

    if let Some((checked, text)) = parse_todo(content) {
        return Some((
            BlockKind::Todo,
            if checked {
                format!("\u{0}{text}")
            } else {
                text
            },
        ));
    }
    if let Some(rest) = content.strip_prefix("- ") {
        return Some((BlockKind::Bullet, rest.to_string()));
    }
    if let Some(rest) = content.strip_prefix("* ") {
        return Some((BlockKind::Bullet, rest.to_string()));
    }
    if let Some(rest) = content.strip_prefix("+ ") {
        return Some((BlockKind::Bullet, rest.to_string()));
    }
    if let Some(rest) = parse_numbered(content) {
        return Some((BlockKind::Numbered, rest));
    }
    if content.starts_with('>') {
        let inner = content[1..].trim_start();
        if let Some(after) = inner.strip_prefix("[!") {
            if let Some(close) = after.find(']') {
                let text = after[close + 1..].trim_start().to_string();
                return Some((BlockKind::Callout, text));
            }
        }
        return Some((BlockKind::Quote, inner.to_string()));
    }
    let hashes = content.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) && content[hashes..].starts_with(' ') {
        let level = hashes.min(3);
        let kind = match level {
            1 => BlockKind::Heading1,
            2 => BlockKind::Heading2,
            _ => BlockKind::Heading3,
        };
        return Some((
            kind,
            strip_closing_hashes(content[hashes..].trim_start()).to_string(),
        ));
    }
    let divider = content.trim();
    if divider.len() >= 3
        && (divider.chars().all(|c| c == '-')
            || divider.chars().all(|c| c == '*')
            || divider.chars().all(|c| c == '_'))
    {
        return Some((BlockKind::Divider, String::new()));
    }
    None
}

fn parse_simion_image_line(content_trimmed: &str) -> Option<&str> {
    let rest = content_trimmed.strip_prefix("![imagem](simion-asset:")?;
    let id = rest.strip_suffix(')')?;
    if id.is_empty() || id.contains(')') || id.chars().any(char::is_whitespace) {
        return None;
    }
    Some(id)
}

/// Parse markdown into block drafts. When `merge_paragraphs` is true, plain
/// lines separated by single newlines are joined into one paragraph (the way
/// markdown renders them).
pub fn parse_blocks(markdown: &str, merge_paragraphs: bool) -> Vec<BlockDraft> {
    parse_blocks_inner(markdown, merge_paragraphs, false)
}

/// Parse revision markdown back into block drafts, restoring `BlockKind::Image`
/// blocks serialized as `![imagem](simion-asset:<id>)`.
pub fn parse_revision_blocks(markdown: &str) -> Vec<BlockDraft> {
    parse_blocks_inner(markdown, true, true)
}

fn parse_blocks_inner(
    markdown: &str,
    merge_paragraphs: bool,
    parse_simion_assets: bool,
) -> Vec<BlockDraft> {
    let normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out: Vec<BlockDraft> = Vec::new();
    let mut i = 0;
    // A blank line ends the paragraph: the next plain line starts a new one.
    let mut after_blank = false;

    while i < lines.len() {
        let line = lines[i];
        let (indent, content) = split_indent(line);
        let content_trimmed = content.trim_end();
        let blank_before = std::mem::take(&mut after_blank);

        // Fenced code.
        if content_trimmed.starts_with("```") || content_trimmed.starts_with("~~~") {
            let fence = content_trimmed.chars().next().unwrap_or('`');
            let fence_len = content_trimmed
                .chars()
                .take_while(|&c| c == fence)
                .count()
                .max(3);
            let lang = crate::syntax::canonical(&content_trimmed[fence_len..]);
            let mut code = String::new();
            i += 1;
            while i < lines.len() {
                let (_, raw) = split_indent(lines[i]);
                let trimmed = raw.trim_end();
                let is_fence_close = trimmed.len() >= fence_len
                    && trimmed.chars().all(|c| c == fence)
                    && !trimmed.is_empty();
                if is_fence_close {
                    i += 1;
                    break;
                }
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[i]);
                i += 1;
            }
            out.push(BlockDraft {
                kind: BlockKind::Code,
                text: code,
                indent,
                lang,
                ..Default::default()
            });
            continue;
        }

        if content_trimmed.trim().is_empty() {
            after_blank = true;
            i += 1;
            continue;
        }

        if parse_simion_assets && let Some(asset_id) = parse_simion_image_line(content_trimmed) {
            out.push(BlockDraft {
                kind: BlockKind::Image,
                text: asset_id.to_owned(),
                indent,
                ..Default::default()
            });
            i += 1;
            continue;
        }

        if let Some((mut kind, mut text)) = parse_block_line(line) {
            let mut checked = false;
            if kind == BlockKind::Todo && text.starts_with('\u{0}') {
                checked = true;
                text.remove(0);
            }

            // Continuation lines for quotes / callouts.
            if matches!(kind, BlockKind::Quote | BlockKind::Callout) {
                i += 1;
                while i < lines.len() {
                    let (next_indent, next) = split_indent(lines[i]);
                    let next_trimmed = next.trim_end();
                    if next_indent != indent || !next_trimmed.starts_with('>') {
                        break;
                    }
                    let inner = next_trimmed[1..].trim_start();
                    if inner.starts_with("[!") {
                        break;
                    }
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(inner);
                    i += 1;
                }
                out.push(BlockDraft {
                    kind,
                    text,
                    checked,
                    indent,
                    emoji: if kind == BlockKind::Callout {
                        "💡".to_owned()
                    } else {
                        String::new()
                    },
                    ..Default::default()
                });
                continue;
            }

            if kind == BlockKind::Paragraph {
                // Handled below (paragraph grouping); parse_block_line never
                // returns Paragraph, but keep the branch for safety.
                kind = BlockKind::Paragraph;
            }

            out.push(BlockDraft {
                kind,
                text,
                checked,
                indent,
                ..Default::default()
            });
            i += 1;
            continue;
        }

        // Plain paragraph line.
        let hard_break = line.ends_with("  ");
        let text = content_trimmed.trim().to_string();
        i += 1;

        if merge_paragraphs && !blank_before {
            if let Some(last) = out.last_mut() {
                if last.kind == BlockKind::Paragraph && last.indent == indent && !hard_break {
                    if !text.is_empty() {
                        if !last.text.is_empty() {
                            last.text.push(' ');
                        }
                        last.text.push_str(&text);
                    }
                    while i < lines.len() {
                        let (next_indent, next) = split_indent(lines[i]);
                        let next_trimmed = next.trim_end();
                        if next_trimmed.trim().is_empty()
                            || next_indent != indent
                            || (parse_simion_assets
                                && parse_simion_image_line(next_trimmed).is_some())
                            || parse_block_line(lines[i]).is_some()
                            || lines[i].starts_with("```")
                        {
                            break;
                        }
                        last.text.push(' ');
                        last.text.push_str(next_trimmed.trim());
                        i += 1;
                    }
                    continue;
                }
            }
        }

        out.push(BlockDraft {
            kind: BlockKind::Paragraph,
            text,
            indent,
            ..Default::default()
        });
    }

    out
}

// ---------------------------------------------------------------------------
// Blocks → markdown
// ---------------------------------------------------------------------------

pub fn to_markdown(blocks: &[Block]) -> String {
    let mut out = String::new();

    for (index, block) in blocks.iter().enumerate() {
        if index > 0 && (needs_blank_line(blocks[index - 1].kind) || needs_blank_line(block.kind)) {
            out.push('\n');
        }
        let indent = "  ".repeat(block.indent as usize);
        match block.kind {
            BlockKind::Paragraph => {
                out.push_str(&indent);
                out.push_str(&block.text);
                out.push('\n');
            }
            BlockKind::Heading1 => {
                out.push_str(&format!("# {}\n", block.text));
            }
            BlockKind::Heading2 => {
                out.push_str(&format!("## {}\n", block.text));
            }
            BlockKind::Heading3 => {
                out.push_str(&format!("### {}\n", block.text));
            }
            BlockKind::Bullet => {
                out.push_str(&format!("{indent}- {}\n", block.text));
            }
            BlockKind::Numbered => {
                out.push_str(&format!("{indent}1. {}\n", block.text));
            }
            BlockKind::Todo => {
                let mark = if block.checked { "x" } else { " " };
                out.push_str(&format!("{indent}- [{mark}] {}\n", block.text));
            }
            BlockKind::Quote => {
                for line in block.text.lines() {
                    out.push_str(&format!("{indent}> {line}\n"));
                }
            }
            BlockKind::Callout => {
                let mut first = true;
                for line in block.text.lines() {
                    if first {
                        out.push_str(&format!("{indent}> [!NOTE] {line}\n"));
                        first = false;
                    } else {
                        out.push_str(&format!("{indent}> {line}\n"));
                    }
                }
                if block.text.is_empty() {
                    out.push_str(&format!("{indent}> [!NOTE]\n"));
                }
            }
            BlockKind::Code => {
                let fence = if block
                    .text
                    .lines()
                    .any(|l| l.trim_start().starts_with("```"))
                {
                    "~~~"
                } else {
                    "```"
                };
                out.push_str(&format!(
                    "{indent}{fence}{}\n",
                    crate::syntax::canonical(&block.lang)
                ));
                out.push_str(&block.text);
                out.push('\n');
                out.push_str(&format!("{indent}{fence}\n"));
            }
            BlockKind::Divider => {
                out.push_str(&format!("{indent}---\n"));
            }
            BlockKind::Image => {
                out.push_str(&format!("{indent}![imagem](simion-asset:{})\n", block.text));
            }
        }
    }

    out.trim_end().to_string() + "\n"
}

fn needs_blank_line(kind: BlockKind) -> bool {
    !kind.is_list()
}

/// Markdown for a whole page, including its title.
pub fn page_markdown(title: &str, blocks: &[Block]) -> String {
    let body = to_markdown(blocks);
    let title = title.trim();
    if title.is_empty() {
        body
    } else {
        format!("# {title}\n\n{body}")
    }
}

// ---------------------------------------------------------------------------
// Markdown → HTML (rich-text clipboard)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlTag {
    Link(usize),
    Strong,
    Em,
    Del,
    Code,
}

impl HtmlTag {
    fn rank(self) -> u8 {
        match self {
            Self::Link(_) => 0,
            Self::Strong => 1,
            Self::Em => 2,
            Self::Del => 3,
            Self::Code => 4,
        }
    }

    fn write_open(self, links: &[(Range<usize>, String)], out: &mut String) {
        match self {
            Self::Link(idx) => {
                out.push_str("<a href=\"");
                escape_html(out, &links[idx].1);
                out.push_str("\">");
            }
            Self::Strong => out.push_str("<strong>"),
            Self::Em => out.push_str("<em>"),
            Self::Del => out.push_str("<del>"),
            Self::Code => out.push_str("<code>"),
        }
    }

    fn write_close(self, out: &mut String) {
        match self {
            Self::Link(_) => out.push_str("</a>"),
            Self::Strong => out.push_str("</strong>"),
            Self::Em => out.push_str("</em>"),
            Self::Del => out.push_str("</del>"),
            Self::Code => out.push_str("</code>"),
        }
    }

    fn matches_style(self, style: InlineStyle) -> bool {
        match self {
            Self::Link(_) => style.link,
            Self::Strong => style.bold,
            Self::Em => style.italic,
            Self::Del => style.strike,
            Self::Code => style.code,
        }
    }
}

fn escape_html(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}

fn span_len_for_tag(layout: &InlineLayout, piece_range: &Range<usize>, tag: HtmlTag) -> usize {
    if let HtmlTag::Link(idx) = tag {
        return layout.links[idx].0.len();
    }
    layout
        .styles
        .iter()
        .filter(|(range, style)| {
            range.start <= piece_range.start
                && piece_range.end <= range.end
                && tag.matches_style(*style)
        })
        .map(|(range, _)| range.len())
        .max()
        .unwrap_or(piece_range.len())
}

fn render_inline_html(text: &str, out: &mut String) {
    let layout = parse_inline(text);
    let mut stack: Vec<HtmlTag> = Vec::new();

    for piece in &layout.pieces {
        if piece.marker {
            continue;
        }
        let link_idx = if piece.style.link {
            layout.links.iter().position(|(range, _)| {
                range.start <= piece.range.start && piece.range.end <= range.end
            })
        } else {
            None
        };

        let mut desired: Vec<HtmlTag> = Vec::with_capacity(5);
        if let Some(idx) = link_idx {
            desired.push(HtmlTag::Link(idx));
        }
        if piece.style.bold {
            desired.push(HtmlTag::Strong);
        }
        if piece.style.italic {
            desired.push(HtmlTag::Em);
        }
        if piece.style.strike {
            desired.push(HtmlTag::Del);
        }
        if piece.style.code {
            desired.push(HtmlTag::Code);
        }

        if let Some(close_from) = stack.iter().position(|tag| !desired.contains(tag)) {
            while stack.len() > close_from {
                if let Some(tag) = stack.pop() {
                    tag.write_close(out);
                }
            }
        }

        let mut to_open: Vec<HtmlTag> = desired
            .into_iter()
            .filter(|tag| !stack.contains(tag))
            .collect();
        to_open.sort_by(|a, b| {
            span_len_for_tag(&layout, &piece.range, *b)
                .cmp(&span_len_for_tag(&layout, &piece.range, *a))
                .then_with(|| a.rank().cmp(&b.rank()))
        });
        for tag in to_open {
            tag.write_open(&layout.links, out);
            stack.push(tag);
        }

        escape_html(out, &text[piece.range.clone()]);
    }

    while let Some(tag) = stack.pop() {
        tag.write_close(out);
    }
}

/// Converts Markdown into clean HTML for rich-text clipboard targets, reusing
/// [`parse_block_line`] and [`parse_inline`].
pub fn markdown_to_html(markdown: &str) -> String {
    enum HtmlBlock {
        Paragraph(Vec<String>),
        Heading(u8, String),
        BulletList(Vec<(Option<&'static str>, String)>),
        NumberedList(Vec<String>),
        Quote(Vec<String>),
        Code(String),
        Divider,
    }

    let normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks: Vec<HtmlBlock> = Vec::new();
    let mut i = 0;
    let mut after_blank = true;

    while i < lines.len() {
        let line = lines[i];
        let (_, content) = split_indent(line);
        let content_trimmed = content.trim_end();

        // Fenced code block.
        if content_trimmed.starts_with("```") || content_trimmed.starts_with("~~~") {
            let fence = content_trimmed.chars().next().unwrap_or('`');
            let fence_len = content_trimmed
                .chars()
                .take_while(|&c| c == fence)
                .count()
                .max(3);
            let mut code_lines: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() {
                let (_, raw) = split_indent(lines[i]);
                let trimmed = raw.trim_end();
                let is_fence_close = !trimmed.is_empty()
                    && trimmed.len() >= fence_len
                    && trimmed.chars().all(|c| c == fence);
                if is_fence_close {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(HtmlBlock::Code(code_lines.join("\n")));
            after_blank = true;
            continue;
        }

        if content_trimmed.trim().is_empty() {
            after_blank = true;
            i += 1;
            continue;
        }

        if let Some((kind, mut text)) = parse_block_line(line) {
            match kind {
                BlockKind::Heading1 => blocks.push(HtmlBlock::Heading(1, text)),
                BlockKind::Heading2 => blocks.push(HtmlBlock::Heading(2, text)),
                BlockKind::Heading3 => blocks.push(HtmlBlock::Heading(3, text)),
                BlockKind::Bullet => {
                    if let Some(HtmlBlock::BulletList(items)) = blocks.last_mut() {
                        items.push((None, text));
                    } else {
                        blocks.push(HtmlBlock::BulletList(vec![(None, text)]));
                    }
                }
                BlockKind::Todo => {
                    let checked = text.starts_with('\u{0}');
                    if checked {
                        text.remove(0);
                    }
                    let prefix = Some(if checked { "☑ " } else { "☐ " });
                    if let Some(HtmlBlock::BulletList(items)) = blocks.last_mut() {
                        items.push((prefix, text));
                    } else {
                        blocks.push(HtmlBlock::BulletList(vec![(prefix, text)]));
                    }
                }
                BlockKind::Numbered => {
                    if let Some(HtmlBlock::NumberedList(items)) = blocks.last_mut() {
                        items.push(text);
                    } else {
                        blocks.push(HtmlBlock::NumberedList(vec![text]));
                    }
                }
                BlockKind::Quote | BlockKind::Callout => {
                    if !after_blank {
                        if let Some(HtmlBlock::Quote(qlines)) = blocks.last_mut() {
                            qlines.push(text);
                            i += 1;
                            continue;
                        }
                    }
                    blocks.push(HtmlBlock::Quote(vec![text]));
                }
                BlockKind::Divider => blocks.push(HtmlBlock::Divider),
                _ => blocks.push(HtmlBlock::Paragraph(vec![text])),
            }
            after_blank = false;
            i += 1;
            continue;
        }

        let text = content_trimmed.to_string();
        if !after_blank {
            if let Some(HtmlBlock::Paragraph(plines)) = blocks.last_mut() {
                plines.push(text);
                i += 1;
                continue;
            }
        }
        blocks.push(HtmlBlock::Paragraph(vec![text]));
        after_blank = false;
        i += 1;
    }

    let mut out = String::new();
    let single_inline_paragraph =
        blocks.len() == 1 && matches!(&blocks[0], HtmlBlock::Paragraph(lines) if lines.len() == 1);

    for block in blocks {
        match block {
            HtmlBlock::Paragraph(lines) => {
                if single_inline_paragraph {
                    render_inline_html(&lines[0], &mut out);
                } else {
                    out.push_str("<p>");
                    for (idx, line) in lines.iter().enumerate() {
                        if idx > 0 {
                            out.push_str("<br>");
                        }
                        render_inline_html(line, &mut out);
                    }
                    out.push_str("</p>");
                }
            }
            HtmlBlock::Heading(level, text) => {
                let tag = match level {
                    1 => "h1",
                    2 => "h2",
                    _ => "h3",
                };
                out.push('<');
                out.push_str(tag);
                out.push('>');
                render_inline_html(&text, &mut out);
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            HtmlBlock::BulletList(items) => {
                out.push_str("<ul>");
                for (prefix, item) in items {
                    out.push_str("<li>");
                    if let Some(prefix) = prefix {
                        out.push_str(prefix);
                    }
                    render_inline_html(&item, &mut out);
                    out.push_str("</li>");
                }
                out.push_str("</ul>");
            }
            HtmlBlock::NumberedList(items) => {
                out.push_str("<ol>");
                for item in items {
                    out.push_str("<li>");
                    render_inline_html(&item, &mut out);
                    out.push_str("</li>");
                }
                out.push_str("</ol>");
            }
            HtmlBlock::Quote(lines) => {
                out.push_str("<blockquote>");
                for (idx, line) in lines.iter().enumerate() {
                    if idx > 0 {
                        out.push_str("<br>");
                    }
                    render_inline_html(line, &mut out);
                }
                out.push_str("</blockquote>");
            }
            HtmlBlock::Code(code) => {
                out.push_str("<pre><code>");
                escape_html(&mut out, &code);
                out.push_str("</code></pre>");
            }
            HtmlBlock::Divider => {
                out.push_str("<hr>");
            }
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Block-kind shortcuts
// ---------------------------------------------------------------------------

/// Prefixes that turn a block into another kind, longest first so that
/// "### " wins over "## " and "# ".
const SHORTCUTS: [(&str, BlockKind); 14] = [
    ("### ", BlockKind::Heading3),
    ("## ", BlockKind::Heading2),
    ("# ", BlockKind::Heading1),
    ("- [ ] ", BlockKind::Todo),
    ("- [x] ", BlockKind::Todo),
    ("[ ] ", BlockKind::Todo),
    ("[] ", BlockKind::Todo),
    ("- ", BlockKind::Bullet),
    ("* ", BlockKind::Bullet),
    ("+ ", BlockKind::Bullet),
    ("1. ", BlockKind::Numbered),
    ("> ", BlockKind::Quote),
    ("```", BlockKind::Code),
    ("---", BlockKind::Divider),
];

/// Detects markdown shortcuts while typing ("# ", "- ", "```" …).
/// Returns the new kind and how many characters to strip from the start.
pub fn shortcut_for(text: &str) -> Option<(BlockKind, usize)> {
    // Shortcuts that end in a space only trigger once the space is typed;
    // "```" and "---" trigger as soon as they are complete.
    SHORTCUTS
        .iter()
        .find(|(prefix, _)| text == *prefix)
        .map(|(prefix, kind)| (*kind, prefix.chars().count()))
}

/// Like [`shortcut_for`], but looks only at the text before the caret (a
/// char index), as Notion does: "# " typed at the start of a block converts
/// it even when there is text after the cursor. The text before the caret
/// must be exactly the prefix.
pub fn shortcut_for_before_caret(text: &str, caret: usize) -> Option<(BlockKind, usize)> {
    let before = &text[..char_to_byte(text, caret.min(text.chars().count()))];
    shortcut_for(before)
}

/// The slash-menu query being typed right before the caret: the char index
/// of the `/` and the text between it and the caret. The `/` must start the
/// block or follow whitespace ("e/ou" does not open the menu) and the query
/// cannot contain whitespace.
pub fn slash_query_before_caret(text: &str, caret: usize) -> Option<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let before = &chars[..caret.min(chars.len())];
    let pos = before.iter().rposition(|c| *c == '/')?;
    if pos > 0 && !before[pos - 1].is_whitespace() {
        return None;
    }
    let query = &before[pos + 1..];
    if query.iter().any(|c| c.is_whitespace()) || query.len() > 24 {
        return None;
    }
    Some((pos, query.iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(id: u64, kind: BlockKind, text: &str) -> Block {
        Block::with_text(id, kind, text)
    }

    #[test]
    fn inline_bold_is_hidden_but_mapped() {
        let text = "um **texto** legal";
        let layout = parse_inline(text);
        assert_eq!(
            layout
                .pieces
                .iter()
                .map(|p| &text[p.range.clone()])
                .collect::<String>(),
            text
        );
        assert!(
            layout
                .pieces
                .iter()
                .any(|p| p.marker && &text[p.range.clone()] == "**")
        );
        assert!(
            layout
                .pieces
                .iter()
                .any(|p| p.style.bold && &text[p.range.clone()] == "texto")
        );
    }

    #[test]
    fn inline_nested_styles() {
        let text = "**negrito com *itálico***";
        let layout = parse_inline(text);
        assert!(
            layout
                .pieces
                .iter()
                .any(|p| p.style.bold && p.style.italic && &text[p.range.clone()] == "itálico")
        );
    }

    #[test]
    fn inline_code_has_priority() {
        let text = "`**não é negrito**`";
        let layout = parse_inline(text);
        assert!(
            layout
                .pieces
                .iter()
                .any(|p| p.style.code && &text[p.range.clone()] == "**não é negrito**")
        );
    }

    #[test]
    fn inline_link() {
        let text = "veja [o site](https://exemplo.com) agora";
        let layout = parse_inline(text);
        assert_eq!(layout.links.len(), 1);
        assert_eq!(layout.links[0].1, "https://exemplo.com");
        assert_eq!(&text[layout.links[0].0.clone()], "o site");
    }

    #[test]
    fn toggle_bold_wraps_and_unwraps() {
        let (text, sel) = toggle_wrap("palavra", (0, 7), "**");
        assert_eq!(text, "**palavra**");
        assert_eq!(sel, (2, 9));
        let (text, sel) = toggle_wrap(&text, sel, "**");
        assert_eq!(text, "palavra");
        assert_eq!(sel, (0, 7));
    }

    #[test]
    fn blank_line_separates_paragraphs() {
        let drafts = parse_blocks("um\ndois\n\ntres\n\n\nquatro\n", true);
        let texts: Vec<&str> = drafts.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(texts, ["um dois", "tres", "quatro"]);
    }

    #[test]
    fn parses_common_markdown() {
        let md = "# Título\n\nUm parágrafo\ncom duas linhas.\n\n- item\n- [x] feito\n\n1. um\n2. dois\n\n> citação\n\n```rust\nfn main() {}\n```\n\n---\n";
        let drafts = parse_blocks(md, true);
        let kinds: Vec<BlockKind> = drafts.iter().map(|d| d.kind).collect();
        assert_eq!(
            kinds,
            vec![
                BlockKind::Heading1,
                BlockKind::Paragraph,
                BlockKind::Bullet,
                BlockKind::Todo,
                BlockKind::Numbered,
                BlockKind::Numbered,
                BlockKind::Quote,
                BlockKind::Code,
                BlockKind::Divider,
            ]
        );
        assert_eq!(drafts[1].text, "Um parágrafo com duas linhas.");
        assert!(drafts[3].checked);
        assert_eq!(drafts[7].lang, "rust");
    }

    #[test]
    fn markdown_roundtrip() {
        let blocks = vec![
            block(1, BlockKind::Heading2, "Título"),
            block(2, BlockKind::Paragraph, "Texto com **negrito**."),
            block(3, BlockKind::Bullet, "item"),
            block(4, BlockKind::Todo, "tarefa"),
            block(5, BlockKind::Code, "fn main() {\n    println!(\"oi\");\n}"),
            block(6, BlockKind::Divider, ""),
        ];
        let mut blocks = blocks;
        blocks[3].checked = true;
        let md = to_markdown(&blocks);
        let drafts = parse_blocks(&md, true);
        assert_eq!(drafts.len(), 6);
        assert_eq!(drafts[3].checked, true);
        assert_eq!(drafts[4].kind, BlockKind::Code);
        assert!(drafts[4].text.contains("println"));
    }

    #[test]
    fn code_language_roundtrip() {
        let mut code = block(1, BlockKind::Code, "let x = 1;");
        code.lang = "JavaScript".to_owned();
        let md = to_markdown(&[code]);
        assert!(md.contains("```javascript\n"));
        let drafts = parse_blocks("```js\nx\n```", true);
        assert_eq!(drafts[0].lang, "javascript");
    }

    #[test]
    fn shortcuts_need_their_trigger() {
        assert!(shortcut_for("-").is_none());
        assert!(shortcut_for("#").is_none());
        assert!(shortcut_for(">").is_none());
        assert_eq!(shortcut_for("- ").map(|s| s.0), Some(BlockKind::Bullet));
        assert_eq!(shortcut_for("# ").map(|s| s.0), Some(BlockKind::Heading1));
        assert_eq!(shortcut_for("> ").map(|s| s.0), Some(BlockKind::Quote));
        assert_eq!(shortcut_for("[ ] ").map(|s| s.0), Some(BlockKind::Todo));
        assert_eq!(shortcut_for("```").map(|s| s.0), Some(BlockKind::Code));
        assert_eq!(shortcut_for("---").map(|s| s.0), Some(BlockKind::Divider));
    }

    #[test]
    fn char_byte_roundtrip() {
        let text = "ação 🚀 fim";
        for (i, _) in text.char_indices() {
            let c = byte_to_char(text, i);
            assert_eq!(char_to_byte(text, c), i);
        }
    }

    #[test]
    fn shortcut_before_caret_matches_prefix_only_at_start() {
        assert_eq!(
            shortcut_for_before_caret("## ", 3),
            Some((BlockKind::Heading2, 3))
        );
        assert_eq!(
            shortcut_for_before_caret("## abc", 3),
            Some((BlockKind::Heading2, 3))
        );
        assert_eq!(
            shortcut_for_before_caret("### ", 4),
            Some((BlockKind::Heading3, 4))
        );
        assert_eq!(
            shortcut_for_before_caret("- [ ] ", 6),
            Some((BlockKind::Todo, 6))
        );
        assert_eq!(shortcut_for_before_caret("x## ", 4), None);
        assert_eq!(shortcut_for_before_caret("#", 1), None);
        // The caret past the prefix means the shortcut was not just typed.
        assert_eq!(shortcut_for_before_caret("# abc", 5), None);
        assert_eq!(shortcut_for_before_caret("é# ", 99), None);
    }

    #[test]
    fn slash_query_needs_word_boundary() {
        assert_eq!(slash_query_before_caret("/", 1), Some((0, String::new())));
        assert_eq!(
            slash_query_before_caret("texto /tit", 10),
            Some((6, "tit".to_owned()))
        );
        assert_eq!(
            slash_query_before_caret("linha\n/h", 8),
            Some((6, "h".to_owned()))
        );
        assert_eq!(slash_query_before_caret("e/ou", 4), None);
        assert_eq!(slash_query_before_caret("e/", 2), None);
        assert_eq!(slash_query_before_caret("/a b", 4), None);
        // Text after the caret does not matter.
        assert_eq!(
            slash_query_before_caret("/h resto", 2),
            Some((0, "h".to_owned()))
        );
    }

    #[test]
    fn pasted_headings_without_blank_lines_are_markdown() {
        // Formato que o Notion escreve ao copiar com formatação.
        let md = "## Titulo 2\nlinha do paragrafo\n### Titulo 3\n- item**negrito**\n- [ ] tarefa";
        assert!(looks_like_markdown(md));
        let drafts = parse_blocks(md, true);
        let kinds: Vec<BlockKind> = drafts.iter().map(|d| d.kind).collect();
        assert_eq!(
            kinds,
            vec![
                BlockKind::Heading2,
                BlockKind::Paragraph,
                BlockKind::Heading3,
                BlockKind::Bullet,
                BlockKind::Todo,
            ]
        );
        assert_eq!(drafts[1].text, "linha do paragrafo");
    }

    #[test]
    fn closing_hashes_are_markers() {
        let drafts = parse_blocks("## Titulo ##\n### Outro ###", true);
        assert_eq!(drafts[0].kind, BlockKind::Heading2);
        assert_eq!(drafts[0].text, "Titulo");
        assert_eq!(drafts[1].kind, BlockKind::Heading3);
        assert_eq!(drafts[1].text, "Outro");
        // "#" no meio do texto continua sendo conteudo.
        let drafts = parse_blocks("## C# #top", true);
        assert_eq!(drafts[0].text, "C# #top");
        // H4 para cima continua caindo em h3, como o app so tem tres niveis.
        let drafts = parse_blocks("#### Fundo ####", true);
        assert_eq!(drafts[0].kind, BlockKind::Heading3);
        assert_eq!(drafts[0].text, "Fundo");
    }

    #[test]
    fn single_line_heading_paste_is_not_a_paragraph() {
        let drafts = parse_blocks("# Titulo", false);
        assert_eq!(drafts[0].kind, BlockKind::Heading1);
    }

    #[test]
    fn image_block_exports_an_asset_reference() {
        let blocks = [
            Block::with_text(1, BlockKind::Paragraph, "antes"),
            Block::with_text(2, BlockKind::Image, "42"),
        ];
        let markdown = to_markdown(&blocks);
        assert!(markdown.contains("![imagem](simion-asset:42)"));
        assert_eq!(markdown.matches("simion-asset:42").count(), 1);
    }

    #[test]
    fn markdown_to_html_basic_inline_styles() {
        assert_eq!(markdown_to_html("**a**"), "<strong>a</strong>");
        assert_eq!(markdown_to_html("*b*"), "<em>b</em>");
        assert_eq!(markdown_to_html("~~c~~"), "<del>c</del>");
        assert_eq!(markdown_to_html("`d`"), "<code>d</code>");
        assert_eq!(markdown_to_html("**a**\n"), "<strong>a</strong>");
    }

    #[test]
    fn markdown_to_html_lists_and_todos() {
        assert_eq!(markdown_to_html("- item"), "<ul><li>item</li></ul>");
        assert_eq!(
            markdown_to_html("- um\n- **dois**"),
            "<ul><li>um</li><li><strong>dois</strong></li></ul>"
        );
        assert_eq!(
            markdown_to_html("1. primeiro\n2. segundo"),
            "<ol><li>primeiro</li><li>segundo</li></ol>"
        );
        assert_eq!(
            markdown_to_html("- [ ] pendente\n- [x] feito"),
            "<ul><li>☐ pendente</li><li>☑ feito</li></ul>"
        );
    }

    #[test]
    fn markdown_to_html_headings_quotes_code_and_paragraphs() {
        assert_eq!(markdown_to_html("# Título"), "<h1>Título</h1>");
        assert_eq!(markdown_to_html("## Seção"), "<h2>Seção</h2>");
        assert_eq!(
            markdown_to_html("### Sub *itálico*"),
            "<h3>Sub <em>itálico</em></h3>"
        );
        assert_eq!(
            markdown_to_html("> citação"),
            "<blockquote>citação</blockquote>"
        );
        assert_eq!(
            markdown_to_html("> linha 1\n> linha 2"),
            "<blockquote>linha 1<br>linha 2</blockquote>"
        );
        assert_eq!(
            markdown_to_html("```rust\nlet x = a < b && **raw**;\n```"),
            "<pre><code>let x = a &lt; b &amp;&amp; **raw**;</code></pre>"
        );
        assert_eq!(
            markdown_to_html("# Título\n\nPrimeiro\n\nSegundo\n\n---"),
            "<h1>Título</h1><p>Primeiro</p><p>Segundo</p><hr>"
        );
    }

    #[test]
    fn markdown_to_html_escapes_text_and_link_href() {
        assert_eq!(
            markdown_to_html(r#"a < b & c > "d" 'e'"#),
            "a &lt; b &amp; c &gt; &quot;d&quot; &#39;e&#39;"
        );
        assert_eq!(
            markdown_to_html(r#"[clique & veja](https://ex.com/?a=1&b="2"<3>)"#),
            r#"<a href="https://ex.com/?a=1&amp;b=&quot;2&quot;&lt;3&gt;">clique &amp; veja</a>"#
        );
    }

    #[test]
    fn markdown_to_html_nested_styles_are_balanced() {
        assert_eq!(
            markdown_to_html("**negrito com *itálico***"),
            "<strong>negrito com <em>itálico</em></strong>"
        );
        assert_eq!(
            markdown_to_html("**a *b* c**"),
            "<strong>a <em>b</em> c</strong>"
        );
        assert_eq!(
            markdown_to_html("***ambos***"),
            "<strong><em>ambos</em></strong>"
        );
        assert_eq!(
            markdown_to_html("[**negrito** normal](https://exemplo.com)"),
            r#"<a href="https://exemplo.com"><strong>negrito</strong> normal</a>"#
        );
        assert_eq!(
            markdown_to_html("**[link](https://exemplo.com) resto**"),
            r#"<strong><a href="https://exemplo.com">link</a> resto</strong>"#
        );
        assert_eq!(
            markdown_to_html("[a](https://a.test)[b](https://b.test)"),
            r#"<a href="https://a.test">a</a><a href="https://b.test">b</a>"#
        );
    }

    #[test]
    fn markdown_to_html_does_not_modify_input() {
        let input = String::from("# Título\n\n**negrito** e [link](https://ex.com?a=1&b=2)\n");
        let snapshot = input.clone();
        let html = markdown_to_html(&input);
        assert_eq!(input, snapshot);
        assert!(html.contains("<h1>Título</h1>"));
        assert!(html.contains("<strong>negrito</strong>"));
    }

    #[test]
    fn parse_revision_blocks_roundtrips_image_blocks_without_touching_code() {
        let blocks = vec![
            Block::with_text(1, BlockKind::Heading1, "Galeria"),
            Block::with_text(2, BlockKind::Paragraph, "Antes da imagem"),
            Block::with_text(3, BlockKind::Image, "42"),
            Block {
                id: 4,
                kind: BlockKind::Code,
                text: "![imagem](simion-asset:99)".to_owned(),
                lang: "markdown".to_owned(),
                ..Block::new(4, BlockKind::Code)
            },
            Block::with_text(5, BlockKind::Paragraph, "Depois da imagem"),
        ];

        let md = to_markdown(&blocks);
        assert!(md.contains("![imagem](simion-asset:42)"));

        let parsed: Vec<Block> = parse_revision_blocks(&md)
            .into_iter()
            .enumerate()
            .map(|(i, draft)| draft.into_block(i as u64 + 1))
            .collect();

        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].kind, BlockKind::Heading1);
        assert_eq!(parsed[0].text, "Galeria");
        assert_eq!(parsed[1].kind, BlockKind::Paragraph);
        assert_eq!(parsed[1].text, "Antes da imagem");
        assert_eq!(parsed[2].kind, BlockKind::Image);
        assert_eq!(parsed[2].text, "42");
        assert_eq!(parsed[3].kind, BlockKind::Code);
        assert_eq!(parsed[3].text, "![imagem](simion-asset:99)");
        assert_eq!(parsed[4].kind, BlockKind::Paragraph);
        assert_eq!(parsed[4].text, "Depois da imagem");
    }
}
