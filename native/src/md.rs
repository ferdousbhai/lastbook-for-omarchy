// SPDX-License-Identifier: MIT
//! Assistant Markdown rendered as GTK widgets: headings, paragraphs, nested lists, blockquotes, fenced code,
//! pipe tables, inline emphasis/code, and clickable citation keys ([S1], [M2], [S1, S3]) turned into `cite:S1` links.

use gtk::{glib, prelude::*};

/// One block of an assistant answer, already converted to Pango markup (with citation links applied).
#[derive(Debug, PartialEq)]
pub enum Block {
    Para(String),
    Heading(String),
    Item { depth: usize, marker: String, markup: String },
    Quote(String),
    Code(String),
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
}

/// Citation keys the assistant writes (S for library/guide sources, M for map results), including grouped forms like [S1, S2].
fn cite_links(escaped: &str, cited: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(escaped.len());
    let mut rest = escaped;
    while let Some(start) = rest.find('[') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find(']') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        let keys: Vec<&str> = inner.split([',', ';']).map(str::trim).collect();
        let all_keys = !keys.is_empty()
            && keys.iter().all(|k| k.len() >= 2 && k.starts_with(['S', 'M']) && k[1..].chars().all(|c| c.is_ascii_digit()));
        if all_keys {
            for k in keys {
                let label = k.trim_start_matches('S');
                // Bracketed and full size: superscripts of [S2][S4] side by side read as "24".
                if cited(k) {
                    out.push_str(&format!("<a href=\"cite:{k}\">[{label}]</a>"));
                } else {
                    out.push_str(&format!("<span alpha=\"60%\">[{label}]</span>"));
                }
            }
        } else {
            out.push('[');
            out.push_str(inner);
            out.push(']');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Converts inline markdown (`code`, **bold**, *italic*, ~~strike~~) into Pango markup with XML escaping and citation links.
fn inline_markup(text: &str, cited: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            out.push_str("<tt>");
            out.push_str(&glib::markup_escape_text(&rest[1..1 + end]));
            out.push_str("</tt>");
            i += end + 2;
            continue;
        }
        if rest.starts_with("**")
            && let Some(end) = rest[2..].find("**")
            && end > 0
        {
            out.push_str("<b>");
            out.push_str(&inline_markup(&rest[2..2 + end], cited));
            out.push_str("</b>");
            i += end + 4;
            continue;
        }
        if rest.starts_with("~~")
            && let Some(end) = rest[2..].find("~~")
            && end > 0
        {
            out.push_str("<s>");
            out.push_str(&inline_markup(&rest[2..2 + end], cited));
            out.push_str("</s>");
            i += end + 4;
            continue;
        }
        if rest.starts_with('*')
            && !rest.starts_with("**")
            && !rest[1..].starts_with(char::is_whitespace)
            && let Some(end) = find_closing_star(&rest[1..])
            && end > 0
        {
            out.push_str("<i>");
            out.push_str(&inline_markup(&rest[1..1 + end], cited));
            out.push_str("</i>");
            i += end + 2;
            continue;
        }
        // Scan a plain chunk up to the next special character (`*`, `` ` ``, `~`).
        let mut next = i + text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        while next < bytes.len() && !matches!(bytes[next], b'*' | b'`' | b'~') {
            next += 1;
        }
        let escaped = glib::markup_escape_text(&text[i..next]);
        out.push_str(&cite_links(&escaped, cited));
        i = next;
    }
    out
}

fn find_closing_star(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'*' && bytes.get(idx + 1) != Some(&b'*') && idx > 0 && !s[..idx].ends_with(char::is_whitespace) {
            return Some(idx);
        }
    }
    None
}

/// Whether a label can show this markup. GtkLabel handles `<a href>` itself, while Pango's parser rejects it,
/// so anchor tags are stripped before validating.
pub fn valid_markup(m: &str) -> bool {
    let mut plain = String::with_capacity(m.len());
    let mut rest = m;
    while let Some(i) = rest.find("<a ") {
        plain.push_str(&rest[..i]);
        match rest[i..].find('>') {
            Some(j) => rest = &rest[i + j + 1..],
            None => return false,
        }
    }
    plain.push_str(rest);
    gtk::pango::parse_markup(&plain.replace("</a>", ""), '\0').is_ok()
}

fn parse_list_item(line: &str) -> Option<(usize, String, &str)> {
    let spaces = line.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
    let trimmed = &line[spaces..];
    let depth = spaces / 2;
    if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")).or_else(|| trimmed.strip_prefix("+ ")) {
        return Some((depth, "•".into(), rest));
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 4 {
        let after = &trimmed[digits..];
        if let Some(rest) = after.strip_prefix(". ").or_else(|| after.strip_prefix(") ")) {
            return Some((depth, format!("{}.", &trimmed[..digits]), rest));
        }
    }
    None
}

fn split_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_owned()).collect();
    if cells.len() >= 2 { Some(cells) } else { None }
}

fn is_table_separator(line: &str) -> bool {
    let Some(cells) = split_table_row(line) else { return false };
    cells.iter().all(|c| {
        let s = c.trim();
        !s.is_empty() && s.bytes().all(|b| matches!(b, b'-' | b':' | b' ')) && s.contains('-')
    })
}

pub fn blocks(md: &str, cited: &dyn Fn(&str) -> bool) -> Vec<Block> {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let flush_para = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            let joined = para.join(" ");
            para.clear();
            let text = joined.trim();
            if !text.is_empty() {
                out.push(Block::Para(inline_markup(text, cited)));
            }
        }
    };

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Fenced code block.
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            flush_para(&mut para, &mut out);
            let fence = if trimmed.starts_with("```") { "```" } else { "~~~" };
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with(fence) {
                code.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            out.push(Block::Code(glib::markup_escape_text(&code.join("\n")).to_string()));
            continue;
        }

        // Blank line ends current paragraph.
        if trimmed.is_empty() {
            flush_para(&mut para, &mut out);
            i += 1;
            continue;
        }

        // Heading (# .. ######).
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
            flush_para(&mut para, &mut out);
            let heading = trimmed[hashes + 1..].trim().trim_end_matches('#').trim();
            if !heading.is_empty() {
                out.push(Block::Heading(inline_markup(heading, cited)));
            }
            i += 1;
            continue;
        }

        // Markdown pipe table (header row followed by --- separator row).
        if i + 1 < lines.len()
            && is_table_separator(lines[i + 1])
            && let Some(raw_headers) = split_table_row(line)
        {
            flush_para(&mut para, &mut out);
            let headers = raw_headers.iter().map(|c| inline_markup(c, cited)).collect();
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len()
                && let Some(cells) = split_table_row(lines[i])
            {
                rows.push(cells.iter().map(|c| inline_markup(c, cited)).collect());
                i += 1;
            }
            out.push(Block::Table { headers, rows });
            continue;
        }

        // Blockquote.
        if let Some(rest) = trimmed.strip_prefix('>') {
            flush_para(&mut para, &mut out);
            let mut quote = vec![rest.trim()];
            i += 1;
            while i < lines.len()
                && let Some(more) = lines[i].trim().strip_prefix('>')
            {
                quote.push(more.trim());
                i += 1;
            }
            let text = quote.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
            if !text.is_empty() {
                out.push(Block::Quote(inline_markup(&text, cited)));
            }
            continue;
        }

        // List item (unordered or ordered).
        if let Some((depth, marker, rest)) = parse_list_item(line) {
            flush_para(&mut para, &mut out);
            out.push(Block::Item { depth, marker, markup: inline_markup(rest.trim(), cited) });
            i += 1;
            continue;
        }

        para.push(trimmed);
        i += 1;
    }
    flush_para(&mut para, &mut out);
    out
}

fn markup_label(markup: &str, class: &str, on_link: impl Fn(&str) + 'static) -> gtk::Label {
    let label = gtk::Label::new(None);
    if valid_markup(markup) {
        label.set_markup(markup);
    } else {
        label.set_text(markup);
    }
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_selectable(true);
    label.set_hexpand(true);
    label.connect_activate_link(move |_, uri| {
        on_link(uri);
        glib::Propagation::Stop
    });
    label
}

/// Renders Markdown into `into` (emptied first). `on_link` receives `"cite:S3"` when a citation is clicked.
pub fn render(into: &gtk::Box, md: &str, cited: &dyn Fn(&str) -> bool, on_link: impl Fn(&str) + Clone + 'static) {
    omui::clear(into);
    for b in blocks(md, cited) {
        match b {
            Block::Para(m) => into.append(&markup_label(&m, "md-p", on_link.clone())),
            Block::Heading(m) => into.append(&markup_label(&m, "md-h", on_link.clone())),
            Block::Quote(m) => into.append(&markup_label(&m, "md-quote", on_link.clone())),
            Block::Code(m) => into.append(&markup_label(&format!("<tt>{m}</tt>"), "md-code", on_link.clone())),
            Block::Item { depth, marker, markup } => {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.set_margin_start(4 + 18 * depth.min(4) as i32);
                let m = gtk::Label::new(Some(&marker));
                m.add_css_class("md-marker");
                m.set_valign(gtk::Align::Start);
                m.set_width_chars(if marker.len() > 2 { 3 } else { 2 });
                m.set_xalign(1.0);
                row.append(&m);
                row.append(&markup_label(&markup, "md-li", on_link.clone()));
                into.append(&row);
            }
            Block::Table { headers, rows } => {
                let grid = gtk::Grid::new();
                grid.add_css_class("md-table");
                grid.set_column_spacing(12);
                grid.set_row_spacing(4);
                for (col, h) in headers.iter().enumerate() {
                    let lbl = markup_label(&format!("<b>{h}</b>"), "md-th", on_link.clone());
                    grid.attach(&lbl, col as i32, 0, 1, 1);
                }
                for (r_idx, row) in rows.iter().enumerate() {
                    for (col, cell) in row.iter().enumerate() {
                        let lbl = markup_label(cell, "md-td", on_link.clone());
                        grid.attach(&lbl, col as i32, (r_idx + 1) as i32, 1, 1);
                    }
                }
                into.append(&grid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_become_links_only_when_cited() {
        let b = blocks("Boil it **one minute** [S2][S9], or [S1, S3] and [M1].", &|k| k != "S9");
        let Block::Para(m) = &b[0] else { panic!("{b:?}") };
        assert!(m.contains("<b>one minute</b>"));
        assert!(m.contains("<a href=\"cite:S2\">[2]</a>"));
        assert!(m.contains("<a href=\"cite:M1\">[M1]</a>"));
        assert!(m.contains("[9]") && !m.contains("cite:S9"), "an uncited key is not a link");
        assert!(m.contains("cite:S1") && m.contains("cite:S3"), "grouped keys split");
        assert!(valid_markup(m));
        assert!(!valid_markup("<b>half"), "unclosed markup is refused");
    }

    #[test]
    fn lists_headings_code_tables_and_escaping() {
        let md = "### Steps\n1. Fill <1 L> & stir\n2. Wait `30 min`\n  - nested *note*\n\n| Volume | Drops |\n|---|---|\n| 1 L | 2 [S1] |\n\n```\na < b\n```";
        let b = blocks(md, &|_| true);
        assert_eq!(b[0], Block::Heading("Steps".into()));
        assert_eq!(b[1], Block::Item { depth: 0, marker: "1.".into(), markup: "Fill &lt;1 L&gt; &amp; stir".into() });
        assert_eq!(b[2], Block::Item { depth: 0, marker: "2.".into(), markup: "Wait <tt>30 min</tt>".into() });
        assert_eq!(b[3], Block::Item { depth: 1, marker: "•".into(), markup: "nested <i>note</i>".into() });
        assert_eq!(
            b[4],
            Block::Table {
                headers: vec!["Volume".into(), "Drops".into()],
                rows: vec![vec!["1 L".into(), "2 <a href=\"cite:S1\">[1]</a>".into()]],
            }
        );
        assert_eq!(b[5], Block::Code("a &lt; b".into()));
    }

    #[test]
    fn brackets_that_are_not_citations_stay() {
        let b = blocks("See [the manual] and [S] and [S1x] at 60 [°C] or […].", &|_| true);
        let Block::Para(m) = &b[0] else { panic!() };
        assert_eq!(m, "See [the manual] and [S] and [S1x] at 60 [°C] or […].");
    }

    #[test]
    fn half_written_markdown_stays_valid_pango() {
        for partial in ["Boil **one minute", "Add `2 drops", "Wait *30", "See [S1"] {
            let b = blocks(partial, &|_| true);
            let Block::Para(m) = &b[0] else { panic!("{b:?}") };
            assert!(valid_markup(m), "invalid markup for {partial:?}: {m}");
        }
    }
}
