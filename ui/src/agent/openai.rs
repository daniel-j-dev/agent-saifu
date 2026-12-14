//! OpenAI's Responses API, with an API key or with the user's ChatGPT plan. The plan's route is
//! stricter: tools come in a namespace, and settings such as a length limit are refused.

use agent_saifu_core::json::{self, Value};

use super::http::Request;
use super::model::*;
use super::policy::ToolSpec;
use super::web;

const API: &str = "https://api.openai.com/v1";
const NAMESPACE: &str = "wallet";
/// OpenAI does not say which efforts a model has when it is listed for an API key.
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
pub const DEFAULT_MODEL: &str = "gpt-6.2-sol";

fn headers(token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("authorization", format!("Bearer {token}")),
        ("content-type", "application/json".to_string()),
    ]
}

pub fn models_request(token: &str) -> Request {
    Request {
        url: format!("{API}/models"),
        headers: headers(token),
        body: None,
    }
}

/// Whether a model in the API's list can hold a conversation with tools.
fn can_chat(id: &str) -> bool {
    const OTHER: [&str; 14] = [
        "audio",
        "realtime",
        "image",
        "transcribe",
        "tts",
        "search",
        "instruct",
        "embedding",
        "moderation",
        "live",
        "translate",
        "gpt-3",
        "gpt-4",
        "chat-latest",
    ];
    id.starts_with("gpt-") && !OTHER.iter().any(|part| id.contains(part))
}

pub fn parse_models(body: &str) -> Result<Vec<Model>, String> {
    let v = json::parse(body).map_err(|_| "The model list could not be read.".to_string())?;
    let model = |id: &str, name: &str, efforts: Vec<String>| Model {
        id: id.to_string(),
        name: if name.is_empty() { id } else { name }.to_string(),
        efforts,
        adaptive: false,
        max_output: 0,
    };
    let all = || EFFORTS.map(str::to_string).to_vec();
    if v.get("models").is_some() {
        // The catalog of a ChatGPT account, in the order it should be shown.
        return Ok(list_of(&v, "models")
            .iter()
            .filter(|m| text_of(m, "visibility") == "list" && !text_of(m, "slug").is_empty())
            .map(|m| {
                let levels: Vec<String> = list_of(m, "supported_reasoning_levels")
                    .iter()
                    .filter_map(|l| l.as_str().or_else(|| l.get("effort")?.as_str()))
                    .map(str::to_string)
                    .collect();
                let levels = if levels.is_empty() { all() } else { levels };
                model(text_of(m, "slug"), text_of(m, "display_name"), levels)
            })
            .collect());
    }
    let mut found: Vec<(u64, Model)> = list_of(&v, "data")
        .iter()
        .filter(|m| can_chat(text_of(m, "id")))
        .map(|m| {
            let created = m.get("created").and_then(Value::as_u64).unwrap_or(0);
            (created, model(text_of(m, "id"), "", all()))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    Ok(found.into_iter().map(|(_, m)| m).collect())
}

fn input(provider: Provider, model: &str, items: &[Item]) -> Value {
    let mut out = vec![];
    for item in items {
        match item {
            Item::User(text) => out.push(Value::object(vec![
                ("role", Value::str("user")),
                ("content", Value::str(text)),
            ])),
            Item::Agent(answer) => {
                // Encrypted reasoning only means something to the model that wrote it.
                if let Some(raw) = &answer.raw
                    && raw.provider == provider
                    && raw.model == model
                    && let Value::Array(own) = &raw.items
                {
                    out.extend(own.iter().cloned());
                    continue;
                }
                if !answer.text.is_empty() {
                    out.push(Value::object(vec![
                        ("role", Value::str("assistant")),
                        ("content", Value::str(&answer.text)),
                    ]));
                }
                for call in &answer.calls {
                    let arguments = match &call.arguments {
                        Ok(v) => v.to_json(),
                        Err(_) => "{}".to_string(),
                    };
                    let mut pairs = vec![
                        ("type", Value::str("function_call")),
                        ("call_id", Value::str(&call.id)),
                        ("name", Value::str(&call.tool)),
                        ("arguments", Value::String(arguments)),
                    ];
                    if provider == Provider::ChatGpt {
                        pairs.push(("namespace", Value::str(NAMESPACE)));
                    }
                    out.push(Value::object(pairs));
                }
            }
            Item::Outputs(outputs) => out.extend(outputs.iter().map(|o| {
                let text = match o.is_error {
                    true => format!("Error: {}", o.text),
                    false => o.text.clone(),
                };
                Value::object(vec![
                    ("type", Value::str("function_call_output")),
                    ("call_id", Value::str(&o.id)),
                    ("output", Value::String(text)),
                ])
            })),
        }
    }
    Value::Array(out)
}

#[allow(clippy::too_many_arguments)]
pub fn request(
    provider: Provider,
    token: &str,
    model: &Model,
    effort: Option<&str>,
    system: &str,
    tools: &[ToolSpec],
    web: bool,
    items: &[Item],
) -> Request {
    let functions: Vec<Value> = tools
        .iter()
        .map(|t| {
            Value::object(vec![
                ("type", Value::str("function")),
                ("name", Value::str(&t.name)),
                ("description", Value::str(&t.description)),
                ("parameters", t.schema.clone()),
                // Strict mode has no optional arguments; the wallet checks them all anyway.
                ("strict", Value::Bool(false)),
            ])
        })
        .collect();
    let mut tools = match provider {
        Provider::ChatGpt => vec![Value::object(vec![
            ("type", Value::str("namespace")),
            ("name", Value::str(NAMESPACE)),
            ("description", Value::str("The user's crypto wallets.")),
            ("tools", Value::Array(functions)),
        ])],
        _ => functions,
    };
    if web {
        tools.push(web::openai_tool());
    }
    let mut pairs = vec![
        ("model", Value::str(&model.id)),
        ("instructions", Value::str(system)),
        ("input", input(provider, &model.id, items)),
        ("tools", Value::Array(tools)),
        // Nothing is kept on OpenAI's side for later requests; the app sends the conversation.
        ("store", Value::Bool(false)),
        ("stream", Value::Bool(true)),
    ];
    if let Some(level) = effort.filter(|e| model.efforts.iter().any(|known| known == e)) {
        pairs.push((
            "reasoning",
            Value::object(vec![("effort", Value::str(level))]),
        ));
    }
    Request {
        url: format!("{API}/responses"),
        headers: headers(token),
        body: Some(Value::object(pairs).to_json()),
    }
}

#[derive(Default)]
pub struct Reader {
    items: Vec<Value>,
    stop: Option<Stop>,
}

impl Reader {
    pub fn event(&mut self, data: &str, on_text: &mut dyn FnMut(&str)) -> Result<(), String> {
        let Ok(v) = json::parse(data) else {
            return Err("The answer could not be read.".to_string());
        };
        let response = v.get("response");
        match text_of(&v, "type") {
            "response.output_text.delta" | "response.refusal.delta" => {
                on_text(text_of(&v, "delta"))
            }
            "response.output_item.added" => {
                let kind = v.get("item").map(|i| text_of(i, "type"));
                let said = self.items.iter().any(|i| text_of(i, "type") == "message");
                if kind == Some("message") && said {
                    on_text("\n\n");
                }
            }
            "response.output_item.done" => self.items.extend(v.get("item").cloned()),
            "response.completed" => {
                let whole = response.map(|r| list_of(r, "output")).unwrap_or_default();
                if whole.len() > self.items.len() {
                    self.items = whole.to_vec();
                }
                self.stop = Some(Stop::Done);
            }
            "response.incomplete" => {
                let why = response
                    .and_then(|r| r.get("incomplete_details"))
                    .map(|d| text_of(d, "reason"));
                self.stop = Some(match why {
                    Some("content_filter") => Stop::Refused(String::new()),
                    _ => Stop::TooLong,
                });
            }
            "response.failed" => {
                let error = response.map(Value::to_json).unwrap_or_default();
                let (code, message) = error_text(&error);
                return Err(explain_code(&code).unwrap_or(format!("OpenAI: {message}")));
            }
            "error" => {
                let (code, message) = error_text(data);
                return Err(explain_code(&code).unwrap_or(format!("OpenAI: {message}")));
            }
            _ => {}
        }
        Ok(())
    }

    pub fn finish(self, provider: Provider, model: &str) -> Result<Step, String> {
        let stop = self.stop.ok_or("The answer broke off. Try again.")?;
        let mut text: Vec<String> = vec![];
        let mut calls = vec![];
        let mut kept = vec![];
        for item in self.items {
            match text_of(&item, "type") {
                "message" => {
                    let said: String = list_of(&item, "content")
                        .iter()
                        .map(|part| {
                            format!("{}{}", text_of(part, "text"), text_of(part, "refusal"))
                        })
                        .collect();
                    if !said.is_empty() {
                        text.push(said);
                    }
                }
                "function_call" => {
                    let given = text_of(&item, "arguments");
                    let arguments = match json::parse(if given.is_empty() { "{}" } else { given }) {
                        Ok(v @ Value::Object(_)) => Ok(v),
                        _ => Err(given.to_string()),
                    };
                    calls.push(Call {
                        id: text_of(&item, "call_id").to_string(),
                        tool: text_of(&item, "name").to_string(),
                        arguments,
                    });
                }
                // Without its encrypted content OpenAI could not find the reasoning again.
                "reasoning" if !text_of(&item, "encrypted_content").is_empty() => {}
                // The provider searched itself; it wants the search back with the reasoning.
                "web_search_call" => {}
                _ => continue,
            }
            kept.push(item);
        }
        Ok(Step {
            answer: Answer {
                text: text.join("\n\n"),
                calls,
                raw: Some(Raw {
                    provider,
                    model: model.to_string(),
                    items: Value::Array(kept),
                }),
            },
            stop,
        })
    }
}

pub const USAGE_URL: &str = "https://chatgpt.com/settings/usage";

fn explain_code(code: &str) -> Option<String> {
    Some(match code {
        "subscription_sharing_usage_limit_exceeded" => format!(
            "Usage limit reached. Review your ChatGPT plan's or this app's limit at {USAGE_URL}"
        ),
        "subscription_sharing_user_not_eligible" => {
            "This ChatGPT account or workspace cannot use its plan in other apps. Use an API key instead.".to_string()
        }
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => {
            "ChatGPT could not check your plan right now. Try again in a moment.".to_string()
        }
        "context_length_exceeded" => {
            "This chat has become too long for the model. Start a new one.".to_string()
        }
        "insufficient_quota" => "The OpenAI account has no credit left.".to_string(),
        _ => return None,
    })
}

pub fn explain(provider: Provider, status: u16, body: &str) -> String {
    let (code, message) = error_text(body);
    if let Some(known) = explain_code(&code) {
        return known;
    }
    match (status, provider) {
        (401, Provider::ChatGpt) => {
            "ChatGPT did not accept the sign-in. Sign in again under Agent settings.".to_string()
        }
        (401, _) => "OpenAI did not accept the API key. Check it under Agent settings.".to_string(),
        (429, _) => "OpenAI's rate limit was reached. Try again in a moment.".to_string(),
        (500.., _) => "OpenAI is unavailable right now. Try again in a moment.".to_string(),
        _ if message.is_empty() => format!("OpenAI answered with HTTP status {status}."),
        _ => format!("OpenAI: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model {
            id: "gpt-6.2-sol".into(),
            name: "GPT".into(),
            efforts: vec!["low".into()],
            adaptive: false,
            max_output: 0,
        }
    }

    fn tool() -> ToolSpec {
        ToolSpec {
            name: "get_info".into(),
            description: "d".into(),
            schema: Value::object(vec![("type", Value::str("object"))]),
            takes_network: false,
        }
    }

    const EVENTS: [&str; 6] = [
        r#"{"type":"response.created","response":{"id":"r"}}"#,
        r#"{"type":"response.output_item.done","item":{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"ENC"}}"#,
        r#"{"type":"response.output_text.delta","delta":"Looking"}"#,
        r#"{"type":"response.output_item.done","item":{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"Looking"}]}}"#,
        r#"{"type":"response.output_item.done","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"get_info","namespace":"wallet","arguments":"{\"a\":1}"}}"#,
        r#"{"type":"response.completed","response":{"output":[]}}"#,
    ];

    fn read(events: &[&str]) -> Result<Step, String> {
        let mut reader = Reader::default();
        for e in events {
            reader.event(e, &mut |_| {})?;
        }
        reader.finish(Provider::ChatGpt, "gpt-6.2-sol")
    }

    fn body(provider: Provider, model: &Model, items: &[Item]) -> Value {
        let r = request(
            provider,
            "t",
            model,
            Some("low"),
            "sys",
            &[tool()],
            false,
            items,
        );
        json::parse(&r.body.unwrap()).unwrap()
    }

    #[test]
    fn answers_go_back_with_their_reasoning_to_the_same_model_only() {
        let step = read(&EVENTS).unwrap();
        assert_eq!(
            (step.answer.text.as_str(), &step.stop),
            ("Looking", &Stop::Done)
        );
        assert_eq!(step.answer.calls[0].id, "call_1");
        let out = Output {
            id: "call_1".into(),
            text: "no".into(),
            is_error: true,
        };
        let items = [
            Item::User("hi".into()),
            Item::Agent(step.answer),
            Item::Outputs(vec![out]),
        ];
        let v = body(Provider::ChatGpt, &model(), &items);
        let sent = list_of(&v, "input");
        assert_eq!(sent.len(), 5);
        assert_eq!(text_of(&sent[1], "encrypted_content"), "ENC");
        assert_eq!(text_of(&sent[4], "output"), "Error: no");
        let other = Model {
            id: "gpt-6-luna".into(),
            ..model()
        };
        let v = body(Provider::OpenAi, &other, &items);
        let sent = list_of(&v, "input");
        assert_eq!(sent.len(), 4, "no reasoning of another model");
        assert_eq!(text_of(&sent[2], "call_id"), "call_1");
        assert!(sent[2].get("namespace").is_none());
    }

    #[test]
    fn the_plan_route_gets_a_namespace_and_nothing_it_refuses() {
        let v = body(Provider::ChatGpt, &model(), &[Item::User("x".into())]);
        let tools = list_of(&v, "tools");
        assert_eq!(text_of(&tools[0], "type"), "namespace");
        assert_eq!(text_of(&list_of(&tools[0], "tools")[0], "name"), "get_info");
        assert_eq!(v.get("store"), Some(&Value::Bool(false)));
        assert_eq!(v.get("stream"), Some(&Value::Bool(true)));
        for refused in [
            "max_output_tokens",
            "temperature",
            "metadata",
            "previous_response_id",
            "user",
        ] {
            assert!(v.get(refused).is_none(), "{refused}");
        }
        let v = body(Provider::OpenAi, &model(), &[]);
        assert_eq!(text_of(&list_of(&v, "tools")[0], "type"), "function");
    }

    #[test]
    fn web_search_is_offered_only_in_chats_with_the_web_and_kept_with_the_answer() {
        for provider in [Provider::ChatGpt, Provider::OpenAi] {
            let kinds = |web: bool| {
                let r = request(provider, "t", &model(), None, "s", &[tool()], web, &[]);
                let v = json::parse(&r.body.unwrap()).unwrap();
                list_of(&v, "tools")
                    .iter()
                    .map(|t| text_of(t, "type").to_string())
                    .collect::<Vec<_>>()
            };
            assert!(!kinds(false).contains(&"web_search".to_string()));
            assert_eq!(kinds(true).last().map(String::as_str), Some("web_search"));
        }
        let events = [
            r#"{"type":"response.output_item.done","item":{"type":"web_search_call","id":"ws_1","status":"completed","action":{"type":"search","query":"nami fund"}}}"#,
            r#"{"type":"response.output_item.done","item":{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"Found it","annotations":[]}]}}"#,
            r#"{"type":"response.completed","response":{"output":[]}}"#,
        ];
        let step = read(&events).unwrap();
        assert_eq!(step.answer.text, "Found it");
        let Value::Array(kept) = step.answer.raw.unwrap().items else {
            panic!()
        };
        assert_eq!(text_of(&kept[0], "type"), "web_search_call");
    }

    #[test]
    fn failures_and_broken_streams_are_errors() {
        assert!(read(&EVENTS[..5]).is_err(), "no completed event");
        let limit = r#"{"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"x"}}}"#;
        assert!(read(&[limit]).unwrap_err().contains(USAGE_URL));
        let cut = r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#;
        assert_eq!(read(&[cut]).unwrap().stop, Stop::TooLong);
        assert!(explain(Provider::ChatGpt, 503, r#"{"detail":"x"}"#).contains("unavailable"));
        assert!(
            explain(
                Provider::OpenAi,
                400,
                r#"{"error":{"message":"bad effort"}}"#
            )
            .contains("bad effort")
        );
    }

    #[test]
    fn both_kinds_of_model_list_are_read() {
        let plan = parse_models(r#"{"models":[{"slug":"gpt-a","display_name":"A","visibility":"list","supported_reasoning_levels":[{"effort":"low"}]},{"slug":"hidden","visibility":"hide"}]}"#).unwrap();
        assert_eq!((plan.len(), plan[0].name.as_str()), (1, "A"));
        assert_eq!(plan[0].efforts, ["low"]);
        let key = parse_models(r#"{"data":[{"id":"gpt-6-luna","created":1},{"id":"gpt-6.2-sol","created":2},{"id":"gpt-image-2.5","created":3},{"id":"text-embedding-3","created":4},{"id":"gpt-4o","created":0}]}"#).unwrap();
        let ids: Vec<&str> = key.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gpt-6.2-sol", "gpt-6-luna"]);
    }
}
