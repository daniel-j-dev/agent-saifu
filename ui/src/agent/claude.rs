//! Anthropic's Messages API. There is no official SDK for Rust, so this is plain HTTP.

use agent_saifu_core::json::{self, Value};

use super::http::Request;
use super::model::*;
use super::policy::ToolSpec;
use super::web;

const API: &str = "https://api.anthropic.com/v1";
const VERSION: &str = "2026-10-21";
/// Lets the API answer with another model when a safety filter of the chosen one declines.
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MOST_OUTPUT: u64 = 32_000;
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";

fn has_fallback(model: &str) -> bool {
    ["claude-opus-5", "claude-sonnet-5-5", "claude-fable-5"]
        .iter()
        .any(|family| model.starts_with(family))
}

fn headers(key: &str) -> Vec<(&'static str, String)> {
    vec![
        ("x-api-key", key.to_string()),
        ("anthropic-version", VERSION.to_string()),
        ("content-type", "application/json".to_string()),
    ]
}

pub fn models_request(key: &str) -> Request {
    Request {
        url: format!("{API}/models?limit=100"),
        headers: headers(key),
        body: None,
    }
}

pub fn parse_models(body: &str) -> Result<Vec<Model>, String> {
    let v = json::parse(body).map_err(|_| "The model list could not be read.".to_string())?;
    let supported = |v: Option<&Value>| {
        v.and_then(|s| s.get("supported")).and_then(Value::as_bool) == Some(true)
    };
    Ok(list_of(&v, "data")
        .iter()
        .filter(|m| !text_of(m, "id").is_empty())
        .map(|m| {
            let can = m.get("capabilities");
            let effort = can.and_then(|c| c.get("effort"));
            let name = text_of(m, "display_name");
            let id = text_of(m, "id");
            Model {
                id: id.to_string(),
                name: if name.is_empty() { id } else { name }.to_string(),
                efforts: ["low", "medium", "high", "xhigh", "max"]
                    .into_iter()
                    .filter(|level| supported(effort.and_then(|e| e.get(level))))
                    .map(str::to_string)
                    .collect(),
                adaptive: supported(
                    can.and_then(|c| c.get("thinking"))
                        .and_then(|t| t.get("types"))
                        .and_then(|t| t.get("adaptive")),
                ),
                max_output: m.get("max_tokens").and_then(Value::as_u64).unwrap_or(0),
            }
        })
        .collect())
}

fn block(kind: &str, fields: Vec<(&str, Value)>) -> Value {
    let mut pairs = vec![("type", Value::str(kind))];
    pairs.extend(fields);
    Value::object(pairs)
}

fn content_of(answer: &Answer) -> Vec<Value> {
    if let Some(raw) = &answer.raw
        && raw.provider == Provider::Claude
        && let Value::Array(blocks) = &raw.items
        && !blocks.is_empty()
    {
        return blocks.clone();
    }
    let mut blocks = vec![];
    if !answer.text.is_empty() {
        blocks.push(block("text", vec![("text", Value::str(&answer.text))]));
    }
    for call in &answer.calls {
        let input = call.arguments.clone().unwrap_or(Value::Object(vec![]));
        blocks.push(block(
            "tool_use",
            vec![
                ("id", Value::str(&call.id)),
                ("name", Value::str(&call.tool)),
                ("input", input),
            ],
        ));
    }
    if blocks.is_empty() {
        blocks.push(block("text", vec![("text", Value::str("(no answer)"))]));
    }
    blocks
}

fn messages(items: &[Item]) -> Value {
    let mut out: Vec<(&str, Vec<Value>)> = vec![];
    for item in items {
        let (role, content) = match item {
            Item::User(text) => (
                "user",
                vec![block("text", vec![("text", Value::str(text))])],
            ),
            Item::Agent(answer) => ("assistant", content_of(answer)),
            Item::Outputs(outputs) => (
                "user",
                outputs
                    .iter()
                    .map(|o| {
                        block(
                            "tool_result",
                            vec![
                                ("tool_use_id", Value::str(&o.id)),
                                ("content", Value::str(&o.text)),
                                ("is_error", Value::Bool(o.is_error)),
                            ],
                        )
                    })
                    .collect(),
            ),
        };
        match out.last_mut() {
            Some((last, blocks)) if *last == role => blocks.extend(content),
            _ => out.push((role, content)),
        }
    }
    Value::Array(
        out.into_iter()
            .map(|(role, content)| {
                Value::object(vec![
                    ("role", Value::str(role)),
                    ("content", Value::Array(content)),
                ])
            })
            .collect(),
    )
}

pub fn request(
    key: &str,
    model: &Model,
    effort: Option<&str>,
    system: &str,
    tools: &[ToolSpec],
    web: bool,
    items: &[Item],
) -> Request {
    let cache = || Value::object(vec![("type", Value::str("ephemeral"))]);
    let limit = match model.max_output {
        0 => MOST_OUTPUT,
        most => most.min(MOST_OUTPUT),
    };
    let mut tools: Vec<Value> = tools
        .iter()
        .map(|t| {
            Value::object(vec![
                ("name", Value::str(&t.name)),
                ("description", Value::str(&t.description)),
                ("input_schema", t.schema.clone()),
            ])
        })
        .collect();
    if web {
        tools.extend(web::claude_tools(&model.id));
    }
    let mut pairs = vec![
        ("model", Value::str(&model.id)),
        ("max_tokens", Value::Number(limit.to_string())),
        ("stream", Value::Bool(true)),
        (
            "system",
            Value::Array(vec![block(
                "text",
                vec![("text", Value::str(system)), ("cache_control", cache())],
            )]),
        ),
        ("tools", Value::Array(tools)),
        ("messages", messages(items)),
        // The tools and the conversation so far are read again at every step.
        ("cache_control", cache()),
    ];
    if model.adaptive {
        pairs.push((
            "thinking",
            Value::object(vec![("type", Value::str("adaptive"))]),
        ));
    }
    if let Some(level) = effort.filter(|e| model.efforts.iter().any(|known| known == e)) {
        pairs.push((
            "output_config",
            Value::object(vec![("effort", Value::str(level))]),
        ));
    }
    let mut headers = headers(key);
    if has_fallback(&model.id) {
        pairs.push(("fallbacks", Value::str("default")));
        headers.push(("anthropic-beta", FALLBACK_BETA.to_string()));
    }
    Request {
        url: format!("{API}/messages"),
        headers,
        body: Some(Value::object(pairs).to_json()),
    }
}

/// Puts the streamed pieces of an answer together.
#[derive(Default)]
pub struct Reader {
    /// Each block, with the JSON text of a tool call's input as far as it arrived.
    blocks: Vec<(Value, String)>,
    stop: Option<String>,
    reason: String,
    finished: bool,
}

impl Reader {
    pub fn event(&mut self, data: &str, on_text: &mut dyn FnMut(&str)) -> Result<(), String> {
        let Ok(v) = json::parse(data) else {
            return Err("The answer could not be read.".to_string());
        };
        match text_of(&v, "type") {
            "content_block_start" => {
                let start = v.get("content_block").cloned().unwrap_or(Value::Null);
                // Cited text comes in many blocks that make up one paragraph.
                let after_text = self.blocks.last().is_some_and(|(b, _)| is_text(b));
                if is_text(&start) && !self.blocks.is_empty() && !after_text {
                    on_text("\n\n");
                }
                on_text(text_of(&start, "text"));
                self.blocks.push((start, String::new()));
            }
            "content_block_delta" => {
                let (Some((block, input)), Some(delta)) = (self.blocks.last_mut(), v.get("delta"))
                else {
                    return Ok(());
                };
                let mut append = |key: &str| {
                    let joined = format!("{}{}", text_of(block, key), text_of(delta, key));
                    set(block, key, Value::String(joined));
                };
                match text_of(delta, "type") {
                    "text_delta" => {
                        append("text");
                        on_text(text_of(delta, "text"));
                    }
                    "thinking_delta" => append("thinking"),
                    "signature_delta" => append("signature"),
                    "input_json_delta" => input.push_str(text_of(delta, "partial_json")),
                    "citations_delta" => {
                        let mut cited = list_of(block, "citations").to_vec();
                        cited.extend(delta.get("citation").cloned());
                        set(block, "citations", Value::Array(cited));
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(delta) = v.get("delta") {
                    if let Some(stop) = delta.get("stop_reason").and_then(Value::as_str) {
                        self.stop = Some(stop.to_string());
                    }
                    if let Some(details) = delta.get("stop_details") {
                        self.reason = text_of(details, "explanation").to_string();
                    }
                }
            }
            "message_stop" => self.finished = true,
            "error" => {
                let (_, message) = error_text(data);
                return Err(format!("Claude stopped with an error: {message}"));
            }
            _ => {}
        }
        Ok(())
    }

    pub fn finish(self, model: &str) -> Result<Step, String> {
        if !self.finished {
            return Err("The answer broke off. Try again.".to_string());
        }
        let stop = match self.stop.as_deref() {
            Some("max_tokens" | "model_context_window_exceeded") => Stop::TooLong,
            Some("refusal") => Stop::Refused(self.reason),
            Some("pause_turn") => Stop::Paused,
            _ => Stop::Done,
        };
        // After another model took over, only the text of the one that declined is kept.
        let is = |b: &Value, kind: &str| text_of(b, "type") == kind;
        let takeover = self.blocks.iter().rposition(|(b, _)| is(b, "fallback"));
        let mut kept = vec![];
        let mut calls = vec![];
        let mut text: Vec<String> = vec![];
        let mut joining = false;
        for (index, (mut b, input)) in self.blocks.into_iter().enumerate() {
            let before = takeover.is_some_and(|at| index <= at);
            if is(&b, "text") {
                if text_of(&b, "text").is_empty() {
                    continue;
                }
                match text.last_mut() {
                    Some(last) if joining => last.push_str(text_of(&b, "text")),
                    _ => text.push(text_of(&b, "text").to_string()),
                }
                joining = true;
                kept.push(b);
                continue;
            }
            joining = false;
            if before {
                continue;
            }
            let arguments = match input.trim() {
                "" => Ok(b.get("input").cloned().unwrap_or(Value::Object(vec![]))),
                json_text => match json::parse(json_text) {
                    Ok(v @ Value::Object(_)) => Ok(v),
                    _ => Err(input.clone()),
                },
            };
            // The provider's own tools (web search) stream their input like the wallet's do.
            if is(&b, "tool_use") || is(&b, "server_tool_use") {
                let shown = arguments.clone().unwrap_or(Value::Object(vec![]));
                set(&mut b, "input", shown);
            }
            if is(&b, "tool_use") {
                calls.push(Call {
                    id: text_of(&b, "id").to_string(),
                    tool: text_of(&b, "name").to_string(),
                    arguments,
                });
            }
            kept.push(b);
        }
        Ok(Step {
            answer: Answer {
                text: text.join("\n\n"),
                calls,
                raw: Some(Raw {
                    provider: Provider::Claude,
                    model: model.to_string(),
                    items: Value::Array(kept),
                }),
            },
            stop,
        })
    }
}

fn is_text(block: &Value) -> bool {
    text_of(block, "type") == "text"
}

pub fn explain(status: u16, body: &str) -> String {
    let (_, message) = error_text(body);
    match status {
        401 => "Anthropic did not accept the API key. Check it under Agent settings.".to_string(),
        402 => "The Anthropic account has no credit left.".to_string(),
        429 => "Anthropic's rate limit was reached. Try again in a moment.".to_string(),
        500.. => "Claude is overloaded right now. Try again in a moment.".to_string(),
        _ if message.is_empty() => format!("Claude answered with HTTP status {status}."),
        _ => format!("Claude: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model {
            id: DEFAULT_MODEL.into(),
            name: "Claude".into(),
            efforts: vec!["low".into(), "high".into()],
            adaptive: true,
            max_output: 128_000,
        }
    }

    fn read(events: &[&str]) -> (Step, String) {
        let (mut reader, mut shown) = (Reader::default(), String::new());
        for e in events {
            reader.event(e, &mut |t| shown.push_str(t)).unwrap();
        }
        (reader.finish("m").unwrap(), shown)
    }

    const ANSWER: [&str; 12] = [
        r#"{"type":"message_start","message":{"id":"msg_1"}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Let me "}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"look."}}"#,
        r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_wallet_balances","input":{}}}"#,
        r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"wallet_"}}"#,
        r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"name\":\"Main\"}"}}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}}"#,
        r#"{"type":"message_stop"}"#,
    ];

    #[test]
    fn a_streamed_answer_is_put_together_and_sent_back_unchanged() {
        let (step, shown) = read(&ANSWER);
        assert_eq!(step.stop, Stop::Done);
        assert_eq!(step.answer.text, "Let me look.");
        assert_eq!(shown.trim(), "Let me look.");
        let call = &step.answer.calls[0];
        assert_eq!(
            (call.id.as_str(), call.tool.as_str()),
            ("toolu_1", "get_wallet_balances")
        );
        assert_eq!(
            text_of(call.arguments.as_ref().unwrap(), "wallet_name"),
            "Main"
        );
        let items = [
            Item::User("hi".into()),
            Item::Agent(step.answer),
            Item::Outputs(vec![Output {
                id: "toolu_1".into(),
                text: "{}".into(),
                is_error: false,
            }]),
            Item::User("more".into()),
        ];
        let body = request("k", &model(), Some("high"), "sys", &[], false, &items)
            .body
            .unwrap();
        let v = json::parse(&body).unwrap();
        let sent = list_of(&v, "messages");
        assert_eq!(sent.len(), 3, "roles alternate");
        let back = list_of(&sent[1], "content");
        assert_eq!(text_of(&back[0], "signature"), "SIG");
        assert_eq!(
            text_of(back[2].get("input").unwrap(), "wallet_name"),
            "Main"
        );
        assert_eq!(
            text_of(&list_of(&sent[2], "content")[0], "tool_use_id"),
            "toolu_1"
        );
        assert_eq!(text_of(v.get("output_config").unwrap(), "effort"), "high");
        assert_eq!(text_of(&v, "fallbacks"), "default");
    }

    #[test]
    fn settings_a_model_lacks_are_left_out() {
        let plain = Model {
            id: "claude-haiku-4-5".into(),
            efforts: vec![],
            adaptive: false,
            max_output: 0,
            ..model()
        };
        let r = request("k", &plain, Some("high"), "s", &[], false, &[]);
        let body = r.body.unwrap();
        for absent in ["effort", "thinking", "fallbacks"] {
            assert!(!body.contains(absent), "{absent}");
        }
        assert!(!r.headers.iter().any(|(n, _)| *n == "anthropic-beta"));
    }

    #[test]
    fn broken_input_refusals_and_cut_answers_are_told_apart() {
        let mut events = ANSWER.to_vec();
        events.remove(9);
        assert!(read(&events).0.answer.calls[0].arguments.is_err());
        let refused = [
            r#"{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"explanation":"no"}}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        assert_eq!(read(&refused).0.stop, Stop::Refused("no".into()));
        let mut reader = Reader::default();
        reader.event(ANSWER[4], &mut |_| {}).unwrap();
        assert!(reader.finish("m").is_err(), "no message_stop");
        let error = r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#;
        assert!(
            Reader::default()
                .event(error, &mut |_| {})
                .unwrap_err()
                .contains("busy")
        );
    }

    #[test]
    fn a_call_of_the_model_that_declined_is_never_run() {
        let mut events = ANSWER.to_vec();
        events.insert(
            10,
            r#"{"type":"content_block_start","index":3,"content_block":{"type":"fallback"}}"#,
        );
        events.insert(11, r#"{"type":"content_block_start","index":4,"content_block":{"type":"text","text":"Done."}}"#);
        let step = read(&events).0;
        assert!(step.answer.calls.is_empty());
        assert_eq!(step.answer.text, "Let me look.\n\nDone.");
        let Value::Array(kept) = step.answer.raw.unwrap().items else {
            panic!()
        };
        assert!(kept.iter().all(|b| text_of(b, "type") == "text"));
    }

    #[test]
    fn web_searches_are_kept_whole_and_cited_text_stays_one_paragraph() {
        let events = [
            r#"{"type":"message_start","message":{"id":"msg_1"}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"server_tool_use","id":"srv_1","name":"web_search","input":{}}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"query\":\"nami"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":" fund\"}"}}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"web_search_tool_result","tool_use_id":"srv_1","content":[{"type":"web_search_result","url":"https://nami.fund","title":"Nami","encrypted_content":"E"}]}}"#,
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Nami Fund "}}"#,
            r#"{"type":"content_block_start","index":3,"content_block":{"type":"text","text":"","citations":[]}}"#,
            r#"{"type":"content_block_delta","index":3,"delta":{"type":"citations_delta","citation":{"type":"web_search_result_location","url":"https://nami.fund","cited_text":"DTFs on Sui","encrypted_index":"I"}}}"#,
            r#"{"type":"content_block_delta","index":3,"delta":{"type":"text_delta","text":"sells funds on Sui."}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let (step, shown) = read(&events);
        assert_eq!(step.answer.text, "Nami Fund sells funds on Sui.");
        assert_eq!(shown.trim(), "Nami Fund sells funds on Sui.");
        assert!(
            step.answer.calls.is_empty(),
            "the provider ran the search itself"
        );
        let raw = step.answer.raw.unwrap();
        let Value::Array(kept) = &raw.items else {
            panic!()
        };
        assert_eq!(text_of(kept[0].get("input").unwrap(), "query"), "nami fund");
        assert_eq!(text_of(&kept[1], "type"), "web_search_tool_result");
        assert_eq!(list_of(&kept[3], "citations").len(), 1);

        let paused = [
            events[0],
            events[1],
            r#"{"type":"message_delta","delta":{"stop_reason":"pause_turn"}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        assert_eq!(read(&paused).0.stop, Stop::Paused);
    }

    #[test]
    fn web_tools_are_offered_only_in_chats_with_the_web() {
        let tools = |web: bool| {
            let body = request("k", &model(), None, "s", &[], web, &[])
                .body
                .unwrap();
            let v = json::parse(&body).unwrap();
            list_of(&v, "tools")
                .iter()
                .map(|t| text_of(t, "name").to_string())
                .collect::<Vec<_>>()
        };
        assert!(tools(false).is_empty());
        assert_eq!(tools(true), ["web_search", "web_fetch"]);
    }

    #[test]
    fn models_come_with_their_abilities() {
        let list = parse_models(
            r#"{"data":[{"id":"claude-opus-5-5","display_name":"Claude Opus 5.5","max_tokens":128000,"capabilities":{"thinking":{"supported":true,"types":{"adaptive":{"supported":true}}},"effort":{"supported":true,"low":{"supported":true},"max":{"supported":true}}}},{"id":"old"}]}"#,
        )
        .unwrap();
        assert_eq!(list[0].efforts, ["low", "max"]);
        assert!(list[0].adaptive && list[0].max_output == 128_000);
        assert_eq!((list[1].name.as_str(), list[1].efforts.len()), ("old", 0));
    }
}
