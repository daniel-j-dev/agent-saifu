//! The little Markdown models write, drawn without any HTML of theirs. Links are shown as text:
//! an address the model picked up somewhere should not be one tap away.

use dioxus::prelude::*;

#[derive(Debug, PartialEq, Clone)]
pub enum Span {
    Plain(String),
    Bold(String),
    Italic(String),
    Code(String),
}

#[derive(Debug, PartialEq, Clone)]
pub enum Block {
    Heading(Vec<Span>),
    Text(Vec<Span>),
    /// The marker (`•` or `1.`), the depth and the text.
    Point(String, usize, Vec<Span>),
    Code(String),
    Table(Vec<Vec<Vec<Span>>>),
}

pub fn spans(text: &str) -> Vec<Span> {
    let mut out = vec![];
    let mut plain = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let found = [
            ("**", Span::Bold as fn(String) -> Span),
            ("__", Span::Bold),
            ("`", Span::Code),
            ("*", Span::Italic),
        ]
        .into_iter()
        .find_map(|(mark, make)| {
            let inner = rest.strip_prefix(mark)?;
            let end = inner.find(mark)?;
            let body = &inner[..end];
            let tight = !body.is_empty() && !body.starts_with(' ') && !body.ends_with(' ');
            (tight || (mark == "`" && !body.is_empty()))
                .then(|| (make(body.to_string()), &inner[end + mark.len()..]))
        });
        if let Some((span, after)) = found {
            if !plain.is_empty() {
                out.push(Span::Plain(std::mem::take(&mut plain)));
            }
            out.push(span);
            rest = after;
            continue;
        }
        // [text](address) becomes "text (address)".
        if c == '['
            && let Some((label, after)) = rest[1..].split_once("](")
            && !label.contains('\n')
            && let Some((address, after)) = after.split_once(')')
        {
            plain.push_str(label);
            if label != address {
                plain.push_str(&format!(" ({address})"));
            }
            rest = after;
            continue;
        }
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if !plain.is_empty() {
        out.push(Span::Plain(plain));
    }
    out
}

fn point(line: &str) -> Option<Block> {
    let depth = (line.len() - line.trim_start().len()) / 2;
    let text = line.trim_start();
    if let Some(body) = ["- ", "* ", "• "].iter().find_map(|m| text.strip_prefix(m)) {
        return Some(Block::Point("•".to_string(), depth, spans(body)));
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let body = text[digits..].strip_prefix(". ")?;
    (1..4)
        .contains(&digits)
        .then(|| Block::Point(format!("{}.", &text[..digits]), depth, spans(body)))
}

fn cells(line: &str) -> Option<Vec<&str>> {
    let inner = line.trim().strip_prefix('|')?;
    Some(
        inner
            .strip_suffix('|')
            .unwrap_or(inner)
            .split('|')
            .map(str::trim)
            .collect(),
    )
}

pub fn blocks(text: &str) -> Vec<Block> {
    let mut out: Vec<Block> = vec![];
    let mut paragraph: Vec<&str> = vec![];
    let mut code: Option<Vec<&str>> = None;
    fn flush(paragraph: &mut Vec<&str>, out: &mut Vec<Block>) {
        if !paragraph.is_empty() {
            out.push(Block::Text(spans(&paragraph.join("\n"))));
            paragraph.clear();
        }
    }
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            match code.take() {
                Some(lines) => out.push(Block::Code(lines.join("\n"))),
                None => {
                    flush(&mut paragraph, &mut out);
                    code = Some(vec![]);
                }
            }
            continue;
        }
        if let Some(lines) = &mut code {
            lines.push(line);
            continue;
        }
        let trimmed = line.trim();
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        let heading = (1..=6)
            .contains(&level)
            .then(|| trimmed[level..].strip_prefix(' '))
            .flatten();
        let rule = trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-');
        if trimmed.is_empty() || rule {
            flush(&mut paragraph, &mut out);
        } else if let Some(title) = heading {
            flush(&mut paragraph, &mut out);
            out.push(Block::Heading(spans(title)));
        } else if let Some(row) = cells(line) {
            flush(&mut paragraph, &mut out);
            if row
                .iter()
                .all(|c| !c.is_empty() && c.chars().all(|c| matches!(c, '-' | ':')))
            {
                continue;
            }
            let row: Vec<Vec<Span>> = row.into_iter().map(spans).collect();
            match out.last_mut() {
                Some(Block::Table(rows)) => rows.push(row),
                _ => out.push(Block::Table(vec![row])),
            }
        } else if let Some(p) = point(line) {
            flush(&mut paragraph, &mut out);
            out.push(p);
        } else {
            paragraph.push(trimmed.strip_prefix("> ").unwrap_or(trimmed));
        }
    }
    flush(&mut paragraph, &mut out);
    if let Some(lines) = code {
        out.push(Block::Code(lines.join("\n")));
    }
    out
}

#[component]
fn Inline(spans: Vec<Span>) -> Element {
    rsx! {
        for span in spans {
            match span {
                Span::Plain(t) => rsx! { "{t}" },
                Span::Bold(t) => rsx! { strong { "{t}" } },
                Span::Italic(t) => rsx! { em { "{t}" } },
                Span::Code(t) => rsx! { code { "{t}" } },
            }
        }
    }
}

#[component]
pub fn Markdown(text: String) -> Element {
    rsx! {
        div { class: "md",
            for block in blocks(&text) {
                match block {
                    Block::Heading(s) => rsx! { h3 { Inline { spans: s } } },
                    Block::Text(s) => rsx! { p { Inline { spans: s } } },
                    Block::Point(mark, depth, s) => rsx! {
                        div { class: "point", style: "margin-left:{depth.min(4) * 16}px",
                            span { "{mark}" }
                            div { Inline { spans: s } }
                        }
                    },
                    Block::Code(t) => rsx! { pre { "{t}" } },
                    Block::Table(rows) => rsx! {
                        div { class: "md-table",
                            table {
                                for row in rows {
                                    tr {
                                        for cell in row {
                                            td { Inline { spans: cell } }
                                        }
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(t: &str) -> Span {
        Span::Plain(t.to_string())
    }

    #[test]
    fn emphasis_code_and_links() {
        assert_eq!(
            spans("You have **2.5 SUI** and `0x1`."),
            [
                plain("You have "),
                Span::Bold("2.5 SUI".into()),
                plain(" and "),
                Span::Code("0x1".into()),
                plain(".")
            ]
        );
        assert_eq!(
            spans("[claim](https://evil.io) now"),
            [plain("claim (https://evil.io) now")]
        );
        assert_eq!(spans("2 * 3 * 4 é **open"), [plain("2 * 3 * 4 é **open")]);
        assert_eq!(spans("*hi*"), [Span::Italic("hi".into())]);
    }

    #[test]
    fn lists_headings_code_and_tables() {
        let got = blocks(
            "## Wallets\n\nTwo:\n- **A**\n  - inner\n1. first\n\n```\nx  y\n```\n| a | b |\n|---|:-:|\n| 1 | 2 |\n---\nend",
        );
        assert_eq!(got[0], Block::Heading(vec![plain("Wallets")]));
        assert_eq!(got[1], Block::Text(vec![plain("Two:")]));
        assert_eq!(
            got[2],
            Block::Point("•".into(), 0, vec![Span::Bold("A".into())])
        );
        assert_eq!(got[3], Block::Point("•".into(), 1, vec![plain("inner")]));
        assert_eq!(got[4], Block::Point("1.".into(), 0, vec![plain("first")]));
        assert_eq!(got[5], Block::Code("x  y".into()));
        assert!(matches!(&got[6], Block::Table(rows) if rows.len() == 2));
        assert_eq!(got[7], Block::Text(vec![plain("end")]));
    }

    #[test]
    fn half_written_text_never_breaks() {
        let whole = "# T\n- **b** `c` [l](u)\n```\ncode\n```\n| x |";
        for end in whole.char_indices().map(|(i, _)| i) {
            blocks(&whole[..end]);
        }
    }
}
