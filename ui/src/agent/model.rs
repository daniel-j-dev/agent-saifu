//! A conversation as the app keeps it, whichever provider answers.

use agent_saifu_core::json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Provider {
    /// The user's ChatGPT plan, after signing in.
    ChatGpt,
    OpenAi,
    Claude,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::ChatGpt, Provider::OpenAi, Provider::Claude];

    pub fn id(self) -> &'static str {
        match self {
            Provider::ChatGpt => "chatgpt",
            Provider::OpenAi => "openai",
            Provider::Claude => "claude",
        }
    }

    pub fn parse(id: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::ChatGpt => "ChatGPT plan",
            Provider::OpenAi => "ChatGPT API key",
            Provider::Claude => "Claude API key",
        }
    }

    pub fn company(self) -> &'static str {
        match self {
            Provider::ChatGpt | Provider::OpenAi => "OpenAI",
            Provider::Claude => "Anthropic",
        }
    }
}

/// A model the account can use.
#[derive(Clone, PartialEq, Debug)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The reasoning efforts it accepts; empty when it has no such setting.
    pub efforts: Vec<String>,
    /// Claude only: whether it decides itself how long to think.
    pub adaptive: bool,
    /// Claude only: the most it can write in one answer.
    pub max_output: u64,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Call {
    pub id: String,
    pub tool: String,
    /// The arguments, or the text that should have been JSON.
    pub arguments: Result<Value, String>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Output {
    pub id: String,
    pub text: String,
    pub is_error: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Answer {
    pub text: String,
    pub calls: Vec<Call>,
    /// Exactly what the provider wrote, which it wants back (it holds its encrypted reasoning).
    pub raw: Option<Raw>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Raw {
    pub provider: Provider,
    pub model: String,
    pub items: Value,
}

/// Only ever appended to: providers tie their reasoning to an unchanged history.
#[derive(Clone, PartialEq, Debug)]
pub enum Item {
    User(String),
    Agent(Answer),
    Outputs(Vec<Output>),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Stop {
    /// The answer is complete, or waits for its tool calls.
    Done,
    /// Cut off at the longest answer.
    TooLong,
    /// The provider paused its own tools (web search) and goes on when asked again.
    Paused,
    Refused(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Step {
    pub answer: Answer,
    pub stop: Stop,
}

/// Sets a field of a JSON object.
pub fn set(target: &mut Value, key: &str, value: Value) {
    if let Value::Object(pairs) = target {
        match pairs.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => pairs.push((key.to_string(), value)),
        }
    }
}

pub fn text_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn list_of<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// What an error answer says, in whichever shape it comes.
pub fn error_text(body: &str) -> (String, String) {
    let Ok(v) = agent_saifu_core::json::parse(body) else {
        return Default::default();
    };
    let error = v.get("error").unwrap_or(&v);
    let code = [
        text_of(error, "code"),
        text_of(error, "type"),
        text_of(&v, "error"),
    ]
    .into_iter()
    .find(|c| !c.is_empty())
    .unwrap_or_default();
    let message = [
        text_of(error, "message"),
        text_of(&v, "detail"),
        text_of(&v, "error_description"),
    ]
    .into_iter()
    .find(|m| !m.is_empty())
    .unwrap_or_default();
    let clean: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    (code.to_string(), clean)
}
