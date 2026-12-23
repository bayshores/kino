//! Lightweight Markdown parser and native GPUI renderer for chat messages.
//!
//! Parses headings, paragraphs, bullet and numbered lists (including nested indentation and task
//! checkboxes), fenced code blocks, blockquotes, horizontal rules, tables, bold, italic,
//! strikethrough, inline code, links (`[label](url)` and bare `https://` URLs), and backslash
//! escapes. Designed to degrade gracefully on incomplete Markdown while an agent is streaming.

use std::ops::Range;
use std::path::PathBuf;

use gpui::{
    App, Div, FontStyle, FontWeight, HighlightStyle, Hsla, SharedString, StrikethroughStyle,
    UnderlineStyle, Window, div, prelude::*, px,
};

use crate::select_text::{LinkRange, selectable_rich};
use crate::theme::{BundledFonts, KinoTheme, ThemeMode};

/// Block-level Markdown elements rendered vertically inside a chat message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        text: InlineDoc,
    },
    Paragraph(InlineDoc),
    BulletList(Vec<BulletItem>),
    OrderedList(Vec<OrderedItem>),
    CodeBlock {
        language: Option<String>,
        code: String,
    },
    Blockquote(Vec<Block>),
    Table {
        headers: Vec<InlineDoc>,
        aligns: Vec<TableAlign>,
        rows: Vec<Vec<InlineDoc>>,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BulletItem {
    pub indent: u8,
    pub checked: Option<bool>,
    pub text: InlineDoc,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedItem {
    pub indent: u8,
    pub marker: String,
    pub text: InlineDoc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

/// Inline text with Markdown markers removed plus sorted, non-overlapping style spans.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineDoc {
    pub plain: String,
    pub spans: Vec<InlineSpan>,
}

/// One styled byte range inside `InlineDoc::plain`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    pub range: Range<usize>,
    pub style: InlineStyle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

impl InlineStyle {
    fn is_plain(&self) -> bool {
        !self.bold && !self.italic && !self.strike && !self.code && self.link.is_none()
    }
}

/// Parses a Markdown message into block-level elements.
pub fn parse_blocks(input: &str) -> Vec<Block> {
    let lines: Vec<&str> = input.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block (``` or ~~~)
        if let Some((fence_char, fence_len, lang)) = parse_fence_open(trimmed) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if is_fence_close(lines[i].trim(), fence_char, fence_len) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(Block::CodeBlock {
                language: (!lang.is_empty()).then(|| lang.to_string()),
                code: code_lines.join("\n"),
            });
            continue;
        }

        // Horizontal rule (---, ***, ___)
        if is_horizontal_rule(trimmed) {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }

        // ATX heading (# .. ######)
        if let Some((level, content)) = parse_heading(trimmed) {
            blocks.push(Block::Heading {
                level,
                text: parse_inline(content),
            });
            i += 1;
            continue;
        }

        // Blockquote (> ...)
        if trimmed.starts_with('>') {
            let mut quoted = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if let Some(rest) = t.strip_prefix('>') {
                    quoted.push(rest.strip_prefix(' ').unwrap_or(rest));
                    i += 1;
                } else {
                    break;
                }
            }
            let inner = parse_blocks(&quoted.join("\n"));
            if !inner.is_empty() {
                blocks.push(Block::Blockquote(inner));
            }
            continue;
        }

        // GFM table (header row + | --- | separator row)
        if i + 1 < lines.len()
            && line.contains('|')
            && let Some(aligns) = parse_table_separator(lines[i + 1])
        {
            let header_cells = split_table_row(line);
            if !header_cells.is_empty() && header_cells.len() == aligns.len() {
                let headers = header_cells.into_iter().map(parse_inline).collect();
                i += 2;
                let mut rows = Vec::new();
                while i < lines.len() {
                    let row_line = lines[i];
                    if row_line.trim().is_empty() || !row_line.contains('|') {
                        break;
                    }
                    let mut cells: Vec<InlineDoc> = split_table_row(row_line)
                        .into_iter()
                        .map(parse_inline)
                        .collect();
                    cells.resize_with(aligns.len(), InlineDoc::default);
                    cells.truncate(aligns.len());
                    rows.push(cells);
                    i += 1;
                }
                blocks.push(Block::Table {
                    headers,
                    aligns,
                    rows,
                });
                continue;
            }
        }

        // Unordered list (- , * , + )
        if parse_bullet_line(line).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                if let Some((indent, checked, first)) = parse_bullet_line(lines[i]) {
                    let mut body = first.to_string();
                    i += 1;
                    while i < lines.len() && is_list_continuation(lines[i]) {
                        body.push('\n');
                        body.push_str(lines[i].trim_start());
                        i += 1;
                    }
                    items.push(BulletItem {
                        indent,
                        checked,
                        text: parse_inline(&body),
                    });
                } else {
                    break;
                }
            }
            blocks.push(Block::BulletList(items));
            continue;
        }

        // Ordered list (1. , 2) )
        if parse_ordered_line(line).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                if let Some((indent, marker, first)) = parse_ordered_line(lines[i]) {
                    let mut body = first.to_string();
                    i += 1;
                    while i < lines.len() && is_list_continuation(lines[i]) {
                        body.push('\n');
                        body.push_str(lines[i].trim_start());
                        i += 1;
                    }
                    items.push(OrderedItem {
                        indent,
                        marker,
                        text: parse_inline(&body),
                    });
                } else {
                    break;
                }
            }
            blocks.push(Block::OrderedList(items));
            continue;
        }

        // Paragraph: collect consecutive plain lines until a blank line or another block start.
        let mut para_lines = vec![line];
        i += 1;
        while i < lines.len() {
            let next = lines[i];
            let next_trimmed = next.trim();
            if next_trimmed.is_empty()
                || parse_fence_open(next_trimmed).is_some()
                || is_horizontal_rule(next_trimmed)
                || parse_heading(next_trimmed).is_some()
                || next_trimmed.starts_with('>')
                || parse_bullet_line(next).is_some()
                || parse_ordered_line(next).is_some()
                || (i + 1 < lines.len()
                    && next.contains('|')
                    && parse_table_separator(lines[i + 1]).is_some())
            {
                break;
            }
            para_lines.push(next);
            i += 1;
        }
        blocks.push(Block::Paragraph(parse_inline(&para_lines.join("\n"))));
    }

    blocks
}

fn parse_fence_open(trimmed: &str) -> Option<(char, usize, &str)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed[count..].trim();
    // Backtick fence info strings cannot contain backticks (otherwise it's inline code).
    if first == '`' && rest.contains('`') {
        return None;
    }
    let lang = rest.split_whitespace().next().unwrap_or("");
    Some((first, count, lang))
}

fn is_fence_close(trimmed: &str, fence_char: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fence_char).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut marker = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if ch != '-' && ch != '*' && ch != '_' {
            return false;
        }
        match marker {
            None => marker = Some(ch),
            Some(prev) if prev != ch => return false,
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

fn parse_heading(trimmed: &str) -> Option<(u8, &str)> {
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    let content = if rest.is_empty() {
        ""
    } else {
        rest.strip_prefix(' ')?.trim()
    };
    // Strip optional closing `###` sequence when preceded by whitespace.
    let content = strip_trailing_hashes(content);
    Some((level as u8, content))
}

fn strip_trailing_hashes(s: &str) -> &str {
    let trimmed = s.trim_end_matches('#');
    if trimmed.len() < s.len() && (trimmed.is_empty() || trimmed.ends_with(' ')) {
        trimmed.trim_end()
    } else {
        s
    }
}

fn leading_indent_level(line: &str) -> (u8, &str) {
    let mut spaces = 0usize;
    let mut idx = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => {
                spaces += 1;
                idx += 1;
            }
            '\t' => {
                spaces += 2;
                idx += 1;
            }
            _ => break,
        }
    }
    let level = (spaces / 2).min(4) as u8;
    (level, &line[idx..])
}

fn parse_bullet_line(line: &str) -> Option<(u8, Option<bool>, &str)> {
    let (indent, rest) = leading_indent_level(line);
    let after = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))?;
    if let Some(body) = after.strip_prefix("[ ] ") {
        Some((indent, Some(false), body))
    } else if let Some(body) = after
        .strip_prefix("[x] ")
        .or_else(|| after.strip_prefix("[X] "))
    {
        Some((indent, Some(true), body))
    } else {
        Some((indent, None, after))
    }
}

fn parse_ordered_line(line: &str) -> Option<(u8, String, &str)> {
    let (indent, rest) = leading_indent_level(line);
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 6 {
        return None;
    }
    let after_digits = &rest[digits..];
    let (sep, body) = if let Some(b) = after_digits.strip_prefix(". ") {
        (".", b)
    } else {
        (")", after_digits.strip_prefix(") ")?)
    };
    Some((indent, format!("{}{sep}", &rest[..digits]), body))
}

fn is_list_continuation(line: &str) -> bool {
    if line.trim().is_empty() {
        return false;
    }
    if !(line.starts_with("  ") || line.starts_with('\t')) {
        return false;
    }
    let trimmed = line.trim();
    parse_bullet_line(line).is_none()
        && parse_ordered_line(line).is_none()
        && parse_fence_open(trimmed).is_none()
        && parse_heading(trimmed).is_none()
        && !trimmed.starts_with('>')
}

fn split_table_row(line: &str) -> Vec<&str> {
    let trimmed = line.trim();
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    trimmed.split('|').map(str::trim).collect()
}

fn parse_table_separator(line: &str) -> Option<Vec<TableAlign>> {
    if !line.contains('|') {
        return None;
    }
    let cells = split_table_row(line);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in cells {
        if cell.is_empty() {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let without_left = cell.strip_prefix(':').unwrap_or(cell);
        let inner = without_left.strip_suffix(':').unwrap_or(without_left);
        if inner.is_empty() || !inner.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => TableAlign::Center,
            (false, true) => TableAlign::Right,
            _ => TableAlign::Left,
        });
    }
    Some(aligns)
}

/// Parses inline Markdown syntax into plain display text plus sorted, non-overlapping spans.
pub fn parse_inline(input: &str) -> InlineDoc {
    let mut doc = InlineDoc::default();
    parse_inline_into(input, &InlineStyle::default(), true, &mut doc);
    doc
}

fn push_styled(doc: &mut InlineDoc, text: &str, style: &InlineStyle) {
    if text.is_empty() {
        return;
    }
    let start = doc.plain.len();
    doc.plain.push_str(text);
    let end = doc.plain.len();
    if !style.is_plain() {
        if let Some(last) = doc.spans.last_mut()
            && last.range.end == start
            && last.style == *style
        {
            last.range.end = end;
            return;
        }
        doc.spans.push(InlineSpan {
            range: start..end,
            style: style.clone(),
        });
    }
}

fn parse_inline_into(input: &str, base: &InlineStyle, allow_links: bool, doc: &mut InlineDoc) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut plain_start = 0usize;

    let flush_plain = |doc: &mut InlineDoc, from: usize, to: usize| {
        if from < to {
            push_styled(doc, &input[from..to], base);
        }
    };

    while i < len {
        let b = bytes[i];

        // 1. Backslash escape for ASCII punctuation.
        if b == b'\\' && i + 1 < len && is_escapable(bytes[i + 1]) {
            flush_plain(doc, plain_start, i);
            push_styled(doc, &input[i + 1..i + 2], base);
            i += 2;
            plain_start = i;
            continue;
        }

        // 2. Inline code (`...` or ``...``).
        if b == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_rel) = find_closing_backticks(&input[i + ticks..], ticks) {
                flush_plain(doc, plain_start, i);
                let raw = &input[i + ticks..i + ticks + close_rel];
                let trimmed = trim_code_span(raw);
                let mut style = base.clone();
                style.code = true;
                push_styled(doc, trimmed, &style);
                i += ticks + close_rel + ticks;
                plain_start = i;
                continue;
            }
            // Unclosed backtick run: consume the whole run as plain text.
            i += ticks;
            continue;
        }

        // 3. Markdown image ![alt](url) or link [label](url).
        if allow_links && (b == b'[' || (b == b'!' && i + 1 < len && bytes[i + 1] == b'[')) {
            let bracket_at = if b == b'!' { i + 1 } else { i };
            if let Some((label, url, next_i)) = parse_markdown_link(input, bracket_at) {
                flush_plain(doc, plain_start, i);
                let mut link_style = base.clone();
                link_style.link = Some(url);
                let shown_label = if label.is_empty() {
                    link_style.link.as_deref().unwrap_or("")
                } else {
                    label
                };
                parse_inline_into(shown_label, &link_style, false, doc);
                i = next_i;
                plain_start = i;
                continue;
            }
        }

        // 4. Bare https:// or http:// URL.
        if allow_links
            && b == b'h'
            && (input[i..].starts_with("https://") || input[i..].starts_with("http://"))
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let url_end = scan_bare_url(input, i);
            if url_end > i + 8 {
                flush_plain(doc, plain_start, i);
                let url = &input[i..url_end];
                let mut link_style = base.clone();
                link_style.link = Some(url.to_string());
                push_styled(doc, url, &link_style);
                i = url_end;
                plain_start = i;
                continue;
            }
        }

        // 5. Strikethrough ~~text~~.
        if b == b'~'
            && i + 1 < len
            && bytes[i + 1] == b'~'
            && !base.strike
            && let Some(close_rel) = find_delim_close(&input[i + 2..], "~~", false)
        {
            flush_plain(doc, plain_start, i);
            let mut style = base.clone();
            style.strike = true;
            parse_inline_into(&input[i + 2..i + 2 + close_rel], &style, allow_links, doc);
            i += 2 + close_rel + 2;
            plain_start = i;
            continue;
        }

        // 6. Bold / italic (* and _).
        if b == b'*' || b == b'_' {
            let word_boundary = b == b'_';
            let prev_is_word = i > 0 && is_word_char(input[..i].chars().next_back());
            if !word_boundary || !prev_is_word {
                let run = bytes[i..].iter().take_while(|&&c| c == b).count();

                // ***bold italic*** or ___bold italic___
                if run >= 3 && (!base.bold || !base.italic) {
                    let delim = if b == b'*' { "***" } else { "___" };
                    if let Some(close_rel) = find_delim_close(&input[i + 3..], delim, word_boundary)
                    {
                        flush_plain(doc, plain_start, i);
                        let mut style = base.clone();
                        style.bold = true;
                        style.italic = true;
                        parse_inline_into(
                            &input[i + 3..i + 3 + close_rel],
                            &style,
                            allow_links,
                            doc,
                        );
                        i += 3 + close_rel + 3;
                        plain_start = i;
                        continue;
                    }
                }

                // **bold** or __bold__
                if run >= 2 && !base.bold {
                    let delim = if b == b'*' { "**" } else { "__" };
                    if let Some(close_rel) = find_delim_close(&input[i + 2..], delim, word_boundary)
                    {
                        flush_plain(doc, plain_start, i);
                        let mut style = base.clone();
                        style.bold = true;
                        parse_inline_into(
                            &input[i + 2..i + 2 + close_rel],
                            &style,
                            allow_links,
                            doc,
                        );
                        i += 2 + close_rel + 2;
                        plain_start = i;
                        continue;
                    }
                }

                // *italic* or _italic_
                if run == 1 && !base.italic {
                    let delim = if b == b'*' { "*" } else { "_" };
                    if let Some(close_rel) = find_delim_close(&input[i + 1..], delim, word_boundary)
                    {
                        flush_plain(doc, plain_start, i);
                        let mut style = base.clone();
                        style.italic = true;
                        parse_inline_into(
                            &input[i + 1..i + 1 + close_rel],
                            &style,
                            allow_links,
                            doc,
                        );
                        i += 1 + close_rel + 1;
                        plain_start = i;
                        continue;
                    }
                }
            }
        }

        // Advance one UTF-8 char.
        i += input[i..].chars().next().map_or(1, char::len_utf8);
    }

    flush_plain(doc, plain_start, len);
}

fn is_escapable(b: u8) -> bool {
    matches!(
        b,
        b'\\'
            | b'`'
            | b'*'
            | b'_'
            | b'{'
            | b'}'
            | b'['
            | b']'
            | b'('
            | b')'
            | b'#'
            | b'+'
            | b'-'
            | b'.'
            | b'!'
            | b'~'
            | b'|'
            | b'>'
    )
}

fn is_word_char(ch: Option<char>) -> bool {
    ch.is_some_and(|c| c.is_alphanumeric())
}

fn find_closing_backticks(rest: &str, ticks: usize) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if run == ticks {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn trim_code_span(raw: &str) -> &str {
    if raw.len() >= 2
        && raw.starts_with(' ')
        && raw.ends_with(' ')
        && raw.bytes().any(|b| b != b' ')
    {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}

/// Finds a matching closing delimiter (`*`, `**`, `***`, `_`, `__`, `___`, `~~`), skipping
/// inline code spans and rejecting whitespace-flanked openers/closers (so `2 * 3 * 4` stays raw).
fn find_delim_close(rest: &str, delim: &str, word_boundary: bool) -> Option<usize> {
    let first = rest.chars().next()?;
    if first.is_whitespace() {
        return None;
    }
    let delim_bytes = delim.as_bytes();
    let dlen = delim_bytes.len();
    let bytes = rest.as_bytes();
    let mut i = 0usize;

    while i + dlen <= bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        // Skip inline code spans while looking for a closing delimiter.
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_rel) = find_closing_backticks(&rest[i + ticks..], ticks) {
                i += ticks + close_rel + ticks;
                continue;
            }
            i += ticks;
            continue;
        }
        if &bytes[i..i + dlen] == delim_bytes && i > 0 {
            // For single `*` or `_`, do not match inside a double `**` or `__` run.
            if dlen == 1
                && (bytes.get(i + 1) == Some(&delim_bytes[0]) || bytes[i - 1] == delim_bytes[0])
            {
                i += 1;
                continue;
            }
            let prev = rest[..i].chars().next_back();
            if prev.is_none_or(char::is_whitespace) {
                i += 1;
                continue;
            }
            if word_boundary && is_word_char(rest[i + dlen..].chars().next()) {
                i += 1;
                continue;
            }
            return Some(i);
        }
        i += rest[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Parses `[label](url)` starting at the `[` byte index, supporting balanced parentheses in the
/// URL and optional angle brackets `<url>` or `"title"`.
fn parse_markdown_link(input: &str, open_bracket: usize) -> Option<(&str, String, usize)> {
    let bytes = input.as_bytes();
    let mut i = open_bracket + 1;
    let mut bracket_depth = 1usize;

    // Scan to the matching `]`, skipping inline code spans and escaped brackets.
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b'`' => {
                let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
                if let Some(close_rel) = find_closing_backticks(&input[i + ticks..], ticks) {
                    i += ticks + close_rel + ticks;
                } else {
                    i += ticks;
                }
            }
            b'[' => {
                bracket_depth += 1;
                i += 1;
            }
            b']' => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    break;
                }
                i += 1;
            }
            b'\n' => return None,
            _ => i += 1,
        }
    }
    if bracket_depth != 0 || i + 1 >= bytes.len() || bytes[i + 1] != b'(' {
        return None;
    }

    let label = &input[open_bracket + 1..i];
    let mut j = i + 2;
    while j < bytes.len() && bytes[j] == b' ' {
        j += 1;
    }

    // Angle-bracket destination: [label](<url with spaces>)
    if j < bytes.len() && bytes[j] == b'<' {
        let url_start = j + 1;
        let close_angle = input[url_start..].find('>')? + url_start;
        let url = input[url_start..close_angle].trim();
        let after = input[close_angle + 1..].trim_start();
        let close_paren_rel = after.find(')')?;
        let next_i = input.len() - after.len() + close_paren_rel + 1;
        if url.is_empty() {
            return None;
        }
        return Some((label, url.to_string(), next_i));
    }

    // Standard destination with balanced parentheses, optional `"title"` before `)`.
    let url_start = j;
    let mut paren_depth = 0usize;
    let mut url_end = None;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' if j + 1 < bytes.len() => j += 2,
            b'(' => {
                paren_depth += 1;
                j += 1;
            }
            b')' => {
                if paren_depth == 0 {
                    let end = url_end.unwrap_or(j);
                    let url = input[url_start..end].trim();
                    if url.is_empty() {
                        return None;
                    }
                    return Some((label, url.to_string(), j + 1));
                }
                paren_depth -= 1;
                j += 1;
            }
            b' ' | b'\t' if url_end.is_none() => {
                url_end = Some(j);
                j += 1;
            }
            b'\n' => return None,
            _ => j += 1,
        }
    }
    None
}

fn scan_bare_url(input: &str, start: usize) -> usize {
    let mut end = start;
    for (rel, ch) in input[start..].char_indices() {
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'') {
            break;
        }
        end = start + rel + ch.len_utf8();
    }
    // Strip trailing sentence punctuation and unmatched closing delimiters.
    while end > start {
        let last = input[start..end].chars().next_back().unwrap();
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => {
                let slice = &input[start..end];
                slice.matches(')').count() > slice.matches('(').count()
            }
            ']' => {
                let slice = &input[start..end];
                slice.matches(']').count() > slice.matches('[').count()
            }
            _ => false,
        };
        if strip {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// Converts a `file://` URL (including percent-encoded spaces and optional `#L10-L20` line
/// fragments) into a local filesystem path.
pub fn parse_file_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let raw_path = rest.split(['#', '?']).next()?;
    let decoded = percent_decode(raw_path)?;
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Renders Markdown `text` for chat message `message_id` with full text selection, inline code
/// typography, and clickable links.
pub fn render_markdown<F>(
    message_id: &str,
    text: &str,
    base_color: Hsla,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_open_link: F,
) -> Div
where
    F: Fn(String, &mut Window, &mut App) + Clone + 'static,
{
    let blocks = parse_blocks(text);
    if blocks.is_empty() {
        return div().w_full();
    }
    let mut seq = 0usize;
    render_block_list(
        message_id,
        &blocks,
        base_color,
        theme,
        fonts,
        &mut seq,
        on_open_link,
    )
}

fn render_block_list<F>(
    message_id: &str,
    blocks: &[Block],
    base_color: Hsla,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    seq: &mut usize,
    on_open_link: F,
) -> Div
where
    F: Fn(String, &mut Window, &mut App) + Clone + 'static,
{
    let mut container = div().w_full().flex().flex_col().gap(px(6.0));
    let dark = theme.mode == ThemeMode::Dark;

    for (idx, block) in blocks.iter().enumerate() {
        match block {
            Block::Heading { level, text } => {
                let (size, line_h, weight) = match level {
                    1 => (18.0, 24.0, FontWeight::BOLD),
                    2 => (16.5, 22.5, FontWeight::SEMIBOLD),
                    3 => (15.0, 21.0, FontWeight::SEMIBOLD),
                    _ => (15.0, 21.0, FontWeight::SEMIBOLD),
                };
                let key = next_key(message_id, seq);
                let mut el = div()
                    .w_full()
                    .font_family(fonts.display.clone())
                    .text_size(px(size))
                    .line_height(px(line_h))
                    .font_weight(weight)
                    .text_color(theme.fg0);
                if idx > 0 {
                    el = el.pt(px(6.0));
                }
                container = container.child(el.child(render_inline(
                    message_id,
                    key,
                    text,
                    true,
                    theme,
                    fonts,
                    on_open_link.clone(),
                )));
            }
            Block::Paragraph(doc) => {
                let key = next_key(message_id, seq);
                container = container.child(
                    div()
                        .w_full()
                        .text_size(px(15.0))
                        .line_height(px(21.0))
                        .text_color(base_color)
                        .child(render_inline(
                            message_id,
                            key,
                            doc,
                            false,
                            theme,
                            fonts,
                            on_open_link.clone(),
                        )),
                );
            }
            Block::BulletList(items) => {
                let mut list = div().w_full().flex().flex_col().gap(px(4.0));
                for item in items {
                    let key = next_key(message_id, seq);
                    let marker = match item.checked {
                        Some(true) => "✓",
                        Some(false) => "☐",
                        None => "•",
                    };
                    let marker_color = match item.checked {
                        Some(true) => theme.ok,
                        _ => theme.fg2,
                    };
                    list = list.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_start()
                            .pl(px(item.indent as f32 * 14.0))
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(14.0))
                                    .text_size(px(15.0))
                                    .line_height(px(21.0))
                                    .text_color(marker_color)
                                    .child(marker),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(px(15.0))
                                    .line_height(px(21.0))
                                    .text_color(base_color)
                                    .child(render_inline(
                                        message_id,
                                        key,
                                        &item.text,
                                        false,
                                        theme,
                                        fonts,
                                        on_open_link.clone(),
                                    )),
                            ),
                    );
                }
                container = container.child(list);
            }
            Block::OrderedList(items) => {
                let mut list = div().w_full().flex().flex_col().gap(px(4.0));
                for item in items {
                    let key = next_key(message_id, seq);
                    list = list.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_start()
                            .pl(px(item.indent as f32 * 14.0))
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .min_w(px(14.0))
                                    .text_size(px(15.0))
                                    .line_height(px(21.0))
                                    .text_color(theme.fg2)
                                    .child(item.marker.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(px(15.0))
                                    .line_height(px(21.0))
                                    .text_color(base_color)
                                    .child(render_inline(
                                        message_id,
                                        key,
                                        &item.text,
                                        false,
                                        theme,
                                        fonts,
                                        on_open_link.clone(),
                                    )),
                            ),
                    );
                }
                container = container.child(list);
            }
            Block::CodeBlock { code, .. } => {
                let key = next_key(message_id, seq);
                let fill = theme.fg0.opacity(if dark { 0.045 } else { 0.035 });
                container = container.child(
                    div()
                        .w_full()
                        .rounded(px(8.0))
                        .bg(fill)
                        .border_1()
                        .border_color(theme.line_soft)
                        .px(px(10.0))
                        .py(px(8.0))
                        .font_family(fonts.code_mono.clone())
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme.fg0)
                        .child(selectable_rich(
                            SharedString::from(message_id.to_string()),
                            key,
                            code.clone(),
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                            theme.accent.opacity(0.32),
                            |_, _, _| {},
                        )),
                );
            }
            Block::Blockquote(inner) => {
                container = container.child(
                    div()
                        .w_full()
                        .pl(px(10.0))
                        .py(px(2.0))
                        .border_l_2()
                        .border_color(theme.line)
                        .child(render_block_list(
                            message_id,
                            inner,
                            theme.fg1,
                            theme,
                            fonts,
                            seq,
                            on_open_link.clone(),
                        )),
                );
            }
            Block::Table {
                headers,
                aligns,
                rows,
            } => {
                let header_fill = theme.fg0.opacity(if dark { 0.045 } else { 0.035 });
                let mut table = div()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.line_soft)
                    .overflow_hidden()
                    .flex()
                    .flex_col();

                let mut head_row = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .bg(header_fill)
                    .px(px(8.0))
                    .py(px(5.0))
                    .gap(px(8.0));
                for (col_idx, cell) in headers.iter().enumerate() {
                    let key = next_key(message_id, seq);
                    let align = aligns.get(col_idx).copied().unwrap_or(TableAlign::Left);
                    head_row = head_row.child(
                        table_cell(align)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(render_inline(
                                message_id,
                                key,
                                cell,
                                true,
                                theme,
                                fonts,
                                on_open_link.clone(),
                            )),
                    );
                }
                table = table.child(head_row);

                for row in rows {
                    let mut body_row = div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .border_t_1()
                        .border_color(theme.line_soft)
                        .px(px(8.0))
                        .py(px(5.0))
                        .gap(px(8.0));
                    for (col_idx, cell) in row.iter().enumerate() {
                        let key = next_key(message_id, seq);
                        let align = aligns.get(col_idx).copied().unwrap_or(TableAlign::Left);
                        body_row = body_row.child(table_cell(align).text_color(base_color).child(
                            render_inline(
                                message_id,
                                key,
                                cell,
                                false,
                                theme,
                                fonts,
                                on_open_link.clone(),
                            ),
                        ));
                    }
                    table = table.child(body_row);
                }
                container = container.child(table);
            }
            Block::Rule => {
                container =
                    container.child(div().w_full().h(px(1.0)).my(px(4.0)).bg(theme.line_soft));
            }
        }
    }

    container
}

fn table_cell(align: TableAlign) -> Div {
    let cell = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_row()
        .text_size(px(12.5))
        .line_height(px(18.0));
    match align {
        TableAlign::Left => cell.justify_start(),
        TableAlign::Center => cell.justify_center(),
        TableAlign::Right => cell.justify_end(),
    }
}

fn next_key(message_id: &str, seq: &mut usize) -> SharedString {
    let id = *seq;
    *seq += 1;
    SharedString::from(format!("{message_id}::{id}"))
}

fn render_inline<F>(
    message_id: &str,
    key: SharedString,
    doc: &InlineDoc,
    in_heading: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_open_link: F,
) -> impl IntoElement
where
    F: Fn(String, &mut Window, &mut App) + 'static,
{
    let dark = theme.mode == ThemeMode::Dark;
    let code_bg = theme.fg0.opacity(if dark { 0.08 } else { 0.06 });

    let mut highlights = Vec::with_capacity(doc.spans.len());
    let mut font_overrides = Vec::new();
    let mut links = Vec::new();

    for span in &doc.spans {
        let mut hs = HighlightStyle::default();
        if span.style.bold {
            hs.font_weight = Some(if in_heading {
                FontWeight::BOLD
            } else {
                FontWeight::SEMIBOLD
            });
            if span.style.link.is_none() {
                hs.color = Some(theme.fg0);
            }
        }
        if span.style.italic {
            hs.font_style = Some(FontStyle::Italic);
        }
        if span.style.strike {
            hs.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: None,
            });
        }
        if span.style.code {
            hs.background_color = Some(code_bg);
            if span.style.link.is_none() {
                hs.color = Some(theme.fg0);
            }
            font_overrides.push((span.range.clone(), fonts.code_mono.clone()));
        }
        if let Some(target) = &span.style.link {
            hs.color = Some(theme.accent);
            hs.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.accent.opacity(0.45)),
                wavy: false,
            });
            links.push(LinkRange {
                range: span.range.clone(),
                target: target.clone(),
            });
        }
        highlights.push((span.range.clone(), hs));
    }

    selectable_rich(
        SharedString::from(message_id.to_string()),
        key,
        doc.plain.clone(),
        highlights,
        font_overrides,
        links,
        theme.accent.opacity(0.32),
        on_open_link,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_bullets_and_file_links_from_real_agent_output() {
        let md = "\
### Output file
- Video: [out.mp4](file:///Users/seane/Library/Application%20Support/kino/data/agent/chat/2ea4a0eba404/work/out.mp4) (1920×1080, 30 fps)
- Measured audio: -11.3 LUFS integrated

### What is inside (built by [build_audio.py](file:///Users/seane/Library/Application%20Support/kino/work/scripts/build_audio.py) and [render_plates.py](file:///Users/seane/Library/Application%20Support/kino/work/scripts/render_plates.py))
- Audio mix: **4 live stems** with `quality:\"draft\"`";

        let blocks = parse_blocks(md);
        assert_eq!(blocks.len(), 4);

        // Heading 1
        match &blocks[0] {
            Block::Heading { level, text } => {
                assert_eq!(*level, 3);
                assert_eq!(text.plain, "Output file");
            }
            other => panic!("expected heading, got {other:?}"),
        }

        // Bullet list 1 with file link
        match &blocks[1] {
            Block::BulletList(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].text.plain, "Video: out.mp4 (1920×1080, 30 fps)");
                assert_eq!(items[0].text.spans.len(), 1);
                let link_span = &items[0].text.spans[0];
                assert_eq!(&items[0].text.plain[link_span.range.clone()], "out.mp4");
                assert_eq!(
                    link_span.style.link.as_deref(),
                    Some(
                        "file:///Users/seane/Library/Application%20Support/kino/data/agent/chat/2ea4a0eba404/work/out.mp4"
                    )
                );
            }
            other => panic!("expected bullet list, got {other:?}"),
        }

        // Heading 2 with two links containing underscores (must NOT italicize `_audio_`!)
        match &blocks[2] {
            Block::Heading { level, text } => {
                assert_eq!(*level, 3);
                assert_eq!(
                    text.plain,
                    "What is inside (built by build_audio.py and render_plates.py)"
                );
                assert_eq!(text.spans.len(), 2);
                assert_eq!(&text.plain[text.spans[0].range.clone()], "build_audio.py");
                assert!(!text.spans[0].style.italic);
                assert_eq!(&text.plain[text.spans[1].range.clone()], "render_plates.py");
                assert!(!text.spans[1].style.italic);
            }
            other => panic!("expected heading with links, got {other:?}"),
        }

        // Bullet list 2 with bold and inline code
        match &blocks[3] {
            Block::BulletList(items) => {
                assert_eq!(
                    items[0].text.plain,
                    "Audio mix: 4 live stems with quality:\"draft\""
                );
                assert_eq!(items[0].text.spans.len(), 2);
                assert!(items[0].text.spans[0].style.bold);
                assert!(items[0].text.spans[1].style.code);
            }
            other => panic!("expected bullet list, got {other:?}"),
        }
    }

    #[test]
    fn parses_fenced_code_ordered_list_blockquote_rule_and_table() {
        let md = "\
> Quoted note
> second line

1. First step
2. Second step

```rust
let x = 1;
```

---

| Stem | Level |
| :--- | ---: |
| Music | `-11.3 LUFS` |";

        let blocks = parse_blocks(md);
        assert_eq!(blocks.len(), 5);
        assert!(matches!(blocks[0], Block::Blockquote(_)));
        match &blocks[1] {
            Block::OrderedList(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].marker, "1.");
                assert_eq!(items[1].marker, "2.");
            }
            other => panic!("expected ordered list, got {other:?}"),
        }
        match &blocks[2] {
            Block::CodeBlock { language, code } => {
                assert_eq!(language.as_deref(), Some("rust"));
                assert_eq!(code, "let x = 1;");
            }
            other => panic!("expected code block, got {other:?}"),
        }
        assert!(matches!(blocks[3], Block::Rule));
        match &blocks[4] {
            Block::Table {
                headers,
                aligns,
                rows,
            } => {
                assert_eq!(headers.len(), 2);
                assert_eq!(aligns, &[TableAlign::Left, TableAlign::Right]);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0][1].plain, "-11.3 LUFS");
                assert!(rows[0][1].spans[0].style.code);
            }
            other => panic!("expected table, got {other:?}"),
        }
    }

    #[test]
    fn preserves_snake_case_math_stars_and_streaming_unclosed_fences() {
        let snake = parse_inline("keep snake_case_name and 2 * 3 * 4 intact");
        assert_eq!(snake.plain, "keep snake_case_name and 2 * 3 * 4 intact");
        assert!(snake.spans.is_empty());

        let streaming = parse_blocks("Working:\n```py\nprint(1)");
        assert_eq!(streaming.len(), 2);
        match &streaming[1] {
            Block::CodeBlock { language, code } => {
                assert_eq!(language.as_deref(), Some("py"));
                assert_eq!(code, "print(1)");
            }
            other => panic!("expected unclosed code block, got {other:?}"),
        }
    }

    #[test]
    fn parses_balanced_parens_in_urls_nested_link_styles_and_bare_urls() {
        let doc = parse_inline(
            "See [**Rust**](https://en.wikipedia.org/wiki/Rust_(programming_language)) or https://example.com/docs.",
        );
        assert_eq!(doc.plain, "See Rust or https://example.com/docs.");
        assert_eq!(doc.spans.len(), 2);
        assert_eq!(&doc.plain[doc.spans[0].range.clone()], "Rust");
        assert!(doc.spans[0].style.bold);
        assert_eq!(
            doc.spans[0].style.link.as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust_(programming_language)")
        );
        assert_eq!(
            &doc.plain[doc.spans[1].range.clone()],
            "https://example.com/docs"
        );
        assert_eq!(
            doc.spans[1].style.link.as_deref(),
            Some("https://example.com/docs")
        );
    }

    #[test]
    fn decodes_file_urls_with_spaces_and_line_fragments() {
        let path = parse_file_url(
            "file:///Users/seane/Library/Application%20Support/kino/data/out.mp4#L10-L20",
        )
        .expect("decoded path");
        assert_eq!(
            path,
            PathBuf::from("/Users/seane/Library/Application Support/kino/data/out.mp4")
        );
        assert_eq!(parse_file_url("https://example.com"), None);
        assert_eq!(parse_file_url("javascript:alert(1)"), None);
    }
}
