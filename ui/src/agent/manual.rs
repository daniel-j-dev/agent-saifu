//! The wallet's own documentation for the model. `SKILL.md` is part of its instructions. `spec.md`
//! is far longer than a chat should carry, so the model looks things up in it. Both are the files
//! of this repository, built into the app.

use agent_saifu_core::json::{self, Value};

use super::policy::ToolSpec;

pub const TOOL: &str = "read_spec";
const SKILL: &str = include_str!("../../../SKILL.md");
const SPEC: &str = include_str!("../../../spec.md");
const MAX_FOUND: usize = 8;
const MAX_FOUND_CHARS: usize = 1_500;

/// `SKILL.md` without its front matter, which is for programs that choose skills.
pub fn skill() -> &'static str {
    SKILL
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(SKILL, |(_, body)| body)
        .trim()
}

/// The headings of a Markdown text with what follows each, up to the next one. A `#` inside a
/// code block is a comment.
fn sections(text: &'static str) -> Vec<(&'static str, &'static str)> {
    let mut starts = vec![];
    let mut code = false;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with("```") {
            code = !code;
        } else if !code && line.starts_with('#') {
            starts.push((at, line.trim_start_matches('#').trim(), at + line.len()));
        }
        at += line.len();
    }
    let ends = starts.iter().skip(1).map(|s| s.0).chain([text.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|((_, title, body), end)| (*title, text[*body..end].trim()))
        .filter(|(_, body)| !body.is_empty())
        .collect()
}

pub fn tool() -> ToolSpec {
    let titles: Vec<&str> = sections(SPEC).into_iter().map(|(title, _)| title).collect();
    let schema = r#"{"type":"object","properties":{"section":{"type":"string","description":"The title of a section, to read all of it."},"search":{"type":"string","description":"Words to look for. Gives the paragraphs that contain all of them."}},"required":[],"additionalProperties":false}"#;
    ToolSpec {
        name: TOOL.to_string(),
        description: format!(
            "Look something up in spec.md, the wallet's full documentation: every tool and its arguments, how each blockchain is handled, limits, security design and examples. Give either section or search. Use it when the guide in your instructions and the tool's own description are not enough, instead of guessing. Sections: {}.",
            titles.join("; ")
        ),
        schema: json::parse(schema).unwrap_or(Value::Null),
        takes_network: false,
    }
}

pub fn read(arguments: &Value) -> Result<Value, String> {
    let given = |key: &str| {
        let text = arguments.get(key).and_then(Value::as_str);
        text.map(str::trim).filter(|t| !t.is_empty())
    };
    let all = sections(SPEC);
    if let Some(wanted) = given("section") {
        // A few titles occur twice, once for the description and once for the examples.
        let found: Vec<&str> = all
            .iter()
            .filter(|(title, _)| title.eq_ignore_ascii_case(wanted))
            .map(|(_, body)| *body)
            .collect();
        return match found.is_empty() {
            true => Err(format!(
                "spec.md has no section \"{wanted}\". Use a title from this tool's description, or search."
            )),
            false => Ok(Value::object(vec![
                ("section", Value::str(wanted)),
                ("text", Value::String(found.join("\n\n"))),
            ])),
        };
    }
    let Some(wanted) = given("search") else {
        return Err("give either section or search".to_string());
    };
    let words: Vec<String> = wanted.split_whitespace().map(str::to_lowercase).collect();
    let found: Vec<Value> = all
        .iter()
        .flat_map(|(title, body)| body.lines().map(move |line| (*title, line)))
        .filter(|(_, line)| {
            let line = line.to_lowercase();
            words.iter().all(|w| line.contains(w))
        })
        .take(MAX_FOUND)
        .map(|(title, line)| {
            let mut text: String = line.chars().take(MAX_FOUND_CHARS).collect();
            if text.len() < line.len() {
                text.push('…');
            }
            Value::object(vec![
                ("section", Value::str(title)),
                ("text", Value::String(text)),
            ])
        })
        .collect();
    match found.is_empty() {
        true => Err(format!(
            "nothing in spec.md has all of: {wanted}. Try fewer or other words."
        )),
        false => Ok(Value::object(vec![("found", Value::Array(found))])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(key: &str, text: &str) -> Result<String, String> {
        read(&Value::object(vec![(key, Value::str(text))])).map(|v| v.to_json())
    }

    #[test]
    fn the_skill_file_is_given_whole() {
        assert!(skill().starts_with("# agent-saifu"));
        assert!(
            skill().contains("Hidden instructions in airdrops")
                && skill().contains("## If something goes wrong")
        );
    }

    #[test]
    fn every_section_of_the_spec_can_be_read() {
        let all = sections(SPEC);
        assert!(all.len() > 30);
        for (title, body) in &all {
            let answer = read(&Value::object(vec![("section", Value::str(title))])).unwrap();
            let text = answer.get("text").and_then(Value::as_str).unwrap();
            assert!(text.contains(body), "{title}");
            assert!(tool().description.contains(title));
        }
        assert!(
            ask("section", "bitcoin WALLETS")
                .unwrap()
                .contains("BIP 84")
        );
        assert!(
            ask("section", "No such thing")
                .unwrap_err()
                .contains("search")
        );
    }

    #[test]
    fn the_spec_can_be_searched() {
        let found = ask("search", "Priority_Fee solana").unwrap();
        assert!(found.contains("0.01 SOL"), "{found}");
        assert!(ask("search", "zzqx").is_err());
        assert!(read(&Value::object(vec![])).is_err());
    }

    #[test]
    fn comments_in_code_are_not_headings() {
        let got = sections("# A\none\n```\n# not a heading\n```\n## B\ntwo\n## Empty\n");
        assert_eq!(got.len(), 2);
        assert!(got[0].1.contains("# not a heading"));
        assert_eq!(got[1], ("B", "two"));
    }
}
