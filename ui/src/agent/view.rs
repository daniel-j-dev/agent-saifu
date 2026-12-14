//! The screens of the Agent tab.

use agent_saifu_core::crypto::secret::SecretString;
use agent_saifu_core::json::Value;
use dioxus::prelude::*;

use super::markdown::Markdown;
use super::model::{Model, Provider};
use super::openai::USAGE_URL;
use super::policy::{self, Permission, SecretInput};
use super::review;
use super::{
    AgentState, CAN_SIGN_IN, Decision, Entry, Fix, Pending, SHOW_CHATGPT_SIGN_IN, SignIn, Status,
};
use crate::fmt::{chain_symbol, trim_amount};
use crate::model::{strings, text};
use crate::state::{AppState, Sheet};
use crate::tx::ReviewView;
use crate::widgets::*;

#[component]
pub fn AgentPage() -> Element {
    let agent = use_context::<AgentState>();
    match agent.settings.read().enabled {
        true => rsx! { EnabledPage {} },
        false => rsx! { EnablePage {} },
    }
}

/// What a new user sees. It has no links and loads nothing.
#[component]
fn EnablePage() -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    rsx! {
        Intro { title: "Meet your agent.", subtitle: "Tell it what to do with your wallets, in your own words." }
        div { class: "panel",
            h3 { "The agent is off" }
            p { class: "sub gap", "Until you enable it, it connects to nothing, accepts no connections and cannot use your wallets." }
            button { class: "primary", onclick: move |_| agent.turn_on(app), "Enable agent" }
        }
        Notice { "Once enabled, it talks to OpenAI or Anthropic, whichever you connect. You choose which wallets it may use, and can turn it off again under Agent settings." }
    }
}

#[component]
fn EnabledPage() -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let provider = agent.provider();
    use_effect(use_reactive!(|provider| {
        if let Some(p) = provider
            && !agent.models.peek().contains_key(&p)
        {
            agent.load_models(p);
        }
    }));
    match provider {
        None => rsx! {
            Intro { title: "Meet your agent.", subtitle: "Tell it what to do with your wallets, in your own words." }
            Connect {}
            Notice { "What you write, and what the agent looks up (addresses, balances, transactions), is sent to the company you choose. Your passwords, recovery phrases and keys are not." }
            button { class: "secondary", onclick: move |_| agent.turn_off(app), "Turn off the agent" }
            Notice { "The agent can only use wallets you give it access to, and asks before it spends." }
        },
        Some(p) => rsx! { Chat { provider: p } },
    }
}

// ---- connecting ---------------------------------------------------------------------------------

/// Every way to connect a model that is not connected yet.
#[component]
fn Connect() -> Element {
    let agent = use_context::<AgentState>();
    let connected = agent.accounts.read().connected.clone();
    let mut open = use_signal(|| None::<Provider>);
    rsx! {
        if CAN_SIGN_IN && SHOW_CHATGPT_SIGN_IN && !connected.contains(&Provider::ChatGpt) {
            ChatGptSignIn {}
        }
        for provider in [Provider::OpenAi, Provider::Claude] {
            if !connected.contains(&provider) {
                div { class: "panel",
                    button {
                        class: "list-link bare",
                        aria_expanded: "{*open.read() == Some(provider)}",
                        onclick: move |_| {
                            let next = (*open.peek() != Some(provider)).then_some(provider);
                            open.set(next);
                        },
                        span { class: "listicon", if provider == Provider::Claude { "✳" } else { "⌘" } }
                        span { class: "grow",
                            strong { "{provider.label()}" }
                            span { class: "sub", "Pay {provider.company()} for what you use" }
                        }
                        b { if *open.read() == Some(provider) { "⌄" } else { "›" } }
                    }
                    if *open.read() == Some(provider) {
                        KeyForm { provider }
                    }
                }
            }
        }
    }
}

#[component]
fn ChatGptSignIn() -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let state = agent.sign_in.read().clone();
    rsx! {
        div { class: "panel",
            h3 { "Use your ChatGPT plan" }
            p { class: "sub gap", "Sign in with ChatGPT and the agent uses the AI usage included in your plan. No API key needed." }
            match state {
                SignIn::Waiting { url, again } => rsx! {
                    if again {
                        Notice { "OpenAI did not accept the first try, so you are not connected yet, even if ChatGPT lists Saifu. A second sign-in page has opened. Finish it there with the same account. If it asks you to upgrade, this account cannot use its plan in Saifu." }
                    }
                    Busy { label: "Finish signing in in your browser…" }
                    if !url.is_empty() {
                        a { class: "link", href: "{url}", "Open the sign-in page again" }
                    }
                    button { class: "secondary", onclick: move |_| agent.cancel_sign_in(), "Cancel" }
                },
                other => rsx! {
                    if let SignIn::Failed(why) = other {
                        Alert { message: why }
                    }
                    button { class: "chatgpt-btn", onclick: move |_| agent.start_sign_in(app, false), "Continue with ChatGPT" }
                    if agent.accounts.read().known_chatgpt {
                        button { class: "secondary", onclick: move |_| agent.start_sign_in(app, true), "Use another account" }
                    }
                },
            }
        }
    }
}

#[component]
fn KeyForm(provider: Provider) -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let key = use_secret();
    let task = use_task();
    let (page, hint) = match provider {
        Provider::Claude => ("https://platform.claude.com/settings/keys", "sk-ant-…"),
        _ => ("https://platform.openai.com/api-keys", "sk-…"),
    };
    let submit = move |_| {
        let text = key.read().trim().to_string();
        if text.is_empty() {
            return app.toast("Paste your API key.");
        }
        agent.connect_key(app, provider, SecretString::new(text), task);
    };
    rsx! {
        Field { label: "API key", value: key, kind: "password", placeholder: hint }
        p { class: "sub hint", "Kept on this device, in a file only your user account can read. "
            a { class: "link", href: page, "Get a key" }
        }
        TaskStatus { task, label: "Checking the key…" }
        button { class: "primary", disabled: task.read().is_busy(), onclick: submit, "Connect" }
    }
}

/// What OpenAI asks apps to show after the first sign-in.
#[component]
pub fn PlanSheet() -> Element {
    let app = use_context::<AppState>();
    rsx! {
        SheetFrame { title: "You're using your ChatGPT plan",
            p { class: "sub gap", "What the agent does in Saifu now counts towards your ChatGPT plan. You can see the usage and set a limit for this app in ChatGPT's settings." }
            button { class: "primary", onclick: move |_| app.close(), "Got it" }
            a { class: "link centered", href: USAGE_URL, "Manage usage" }
        }
    }
}

// ---- the chat -----------------------------------------------------------------------------------

const IDEAS: [&str; 4] = [
    "What do I have?",
    "What happened in my wallet lately?",
    "Swap 10 USDC to SUI",
    "Send all my SOL to an address",
];

/// Keeps the newest message in view, unless the user scrolled up to read.
const FOLLOW: &str = "const b = document.scrollingElement; \
    if (b && b.scrollHeight - b.scrollTop - b.clientHeight < 320) { b.scrollTop = b.scrollHeight; }";
const TO_CARD: &str =
    "document.querySelector('.approval')?.scrollIntoView({ block: 'start', behavior: 'smooth' });";
const TO_END: &str = "const b = document.scrollingElement; if (b) b.scrollTop = b.scrollHeight;";

/// Tells the app whether the chat bar has scrolled out of sight. One listener at a time, also
/// when the chat is shown again.
const WATCH_BAR: &str = r#"
    const check = () => {
        const bar = document.querySelector('.chat-bar-spot');
        const gone = bar ? bar.getBoundingClientRect().bottom < 0 : false;
        if (gone !== window.__saifuBarGone) {
            window.__saifuBarGone = gone;
            dioxus.send(gone);
        }
    };
    if (window.__saifuBarWatch) {
        window.removeEventListener('scroll', window.__saifuBarWatch);
        window.removeEventListener('resize', window.__saifuBarWatch);
    }
    window.__saifuBarWatch = check;
    window.__saifuBarGone = undefined;
    window.addEventListener('scroll', check, { passive: true });
    window.addEventListener('resize', check, { passive: true });
    check();
    await new Promise(() => {});
"#;

/// The model, the wallet access, the wallet list and a new chat; above the chat, and over it on
/// request once the chat has scrolled.
#[component]
fn ChatBar(provider: Provider, floating: bool) -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let access = app.agent_access.read().len();
    let busy = *agent.busy.read();
    let empty = agent.entries.read().is_empty();
    let models = agent.models.read().get(&provider).cloned();
    let model = agent.model(provider);
    rsx! {
        div { class: "chat-bar",
            button { class: "pill", onclick: move |_| app.open(Sheet::AgentSettings),
                match (&model, &models) {
                    (Some(m), _) => rsx! {
                        "{m.name}"
                        Caret {}
                    },
                    (None, Some(Err(_))) => rsx! {
                        "Model unavailable"
                        Caret {}
                    },
                    _ => rsx! { "Loading models…" },
                }
            }
            button { class: "pill", onclick: move |_| app.open(Sheet::AgentSettings),
                match access {
                    0 => rsx! { "No wallet access" },
                    1 => rsx! { "1 wallet" },
                    n => rsx! { "{n} wallets" },
                }
            }
            span { class: "spacer" }
            // In place, the app's header above has this button already.
            if floating {
                button {
                    class: "icon-btn",
                    aria_label: "Manage wallets",
                    title: "Manage wallets",
                    onclick: move |_| app.open(Sheet::Wallets),
                    "▦"
                }
            }
            button {
                class: "icon-btn",
                aria_label: "New chat",
                title: "New chat",
                disabled: busy || empty,
                onclick: move |_| agent.new_chat(),
                "＋"
            }
        }
    }
}

#[component]
fn Chat(provider: Provider) -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let mut draft = agent.draft;
    let access = app.agent_access.read().len();
    let has_wallets = !app.wallet_list().is_empty();
    let busy = *agent.busy.read();
    let entries = agent.entries.read().clone();
    let pending = agent.pending.read().clone();
    use_effect(move || {
        let _ = agent.entries.read().len();
        document::eval(FOLLOW);
    });
    use_effect(move || {
        if agent.pending.read().is_some() {
            document::eval(TO_CARD);
        }
    });
    // Whether the bar has scrolled out of sight, and whether the user opened it over the chat.
    let mut away = use_signal(|| false);
    let mut shown = use_signal(|| false);
    use_future(move || async move {
        let mut watch = document::eval(WATCH_BAR);
        while let Ok(gone) = watch.recv::<bool>().await {
            if *away.peek() != gone {
                away.set(gone);
            }
            if !gone && *shown.peek() {
                shown.set(false);
            }
        }
    });
    let models = agent.models.read().get(&provider).cloned();
    let writing = matches!(entries.last(), Some(Entry::Agent(_)));
    rsx! {
        div { class: "chat-bar-spot",
            ChatBar { provider, floating: false }
        }
        if *away.read() {
            div { class: "chat-float",
                if *shown.read() {
                    div { class: "chat-float-panel",
                        ChatBar { provider, floating: true }
                    }
                }
                button {
                    class: "chat-float-toggle",
                    aria_label: if *shown.read() { "Hide the chat bar" } else { "Show the chat bar" },
                    title: if *shown.read() { "Hide the chat bar" } else { "Show the chat bar" },
                    aria_expanded: "{shown}",
                    onclick: move |_| shown.toggle(),
                    // One glyph, turned over when open: "⌃" sits high in most fonts.
                    span { class: if *shown.read() { "chevron open" } else { "chevron" }, "⌄" }
                }
            }
        }
        if let Some(Err(why)) = &models {
            Alert { message: why.clone() }
            button { class: "secondary", onclick: move |_| agent.load_models(provider), "Try again" }
        }
        if entries.is_empty() {
            div { class: "empty",
                div { class: "agent-mark", "✦" }
                h2 { "What can I do for you?" }
                if has_wallets && access == 0 {
                    p { class: "sub gap", "Choose a wallet the agent may use. You enter its password once; the agent never sees it." }
                    button { class: "secondary", onclick: move |_| app.open(Sheet::AgentSettings), "Give access to a wallet" }
                } else if !has_wallets {
                    p { class: "sub gap", "You have no wallet yet. Create one, then give the agent access to it." }
                    button { class: "secondary", onclick: move |_| app.open(Sheet::Create), "Create a wallet" }
                } else {
                    div { class: "ideas",
                        for idea in IDEAS {
                            button { key: "{idea}", class: "idea", onclick: move |_| draft.set(idea.to_string()), "{idea}" }
                        }
                    }
                }
            }
        }
        div { class: "agent-chat", role: "log",
            for (index , entry) in entries.iter().enumerate() {
                EntryView { key: "{index}", entry: entry.clone() }
            }
            if pending.is_some() {
                ApprovalCard {}
            } else if busy && !writing {
                div { class: "thinking", role: "status", span {} span {} span {} }
            }
        }
        Composer { provider, busy }
    }
}

#[component]
fn Composer(provider: Provider, busy: bool) -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let mut draft = agent.draft;
    let mut send = move || {
        let text = draft.peek().clone();
        if agent.send(app, &text) {
            draft.set(String::new());
            document::eval(TO_END);
        }
    };
    let rows = draft.read().lines().count().clamp(1, 5);
    rsx! {
        div { class: "agent-composer",
            div { class: "agent-composer-box",
                textarea {
                    rows: "{rows}",
                    aria_label: "Message to the agent",
                    placeholder: "Ask your agent to do something…",
                    value: "{draft}",
                    oninput: move |e| draft.set(e.value()),
                    onkeydown: move |e| {
                        if e.key() == Key::Enter && !e.modifiers().shift() && !e.is_composing() {
                            e.prevent_default();
                            e.stop_propagation();
                            send();
                        }
                    },
                }
                if busy {
                    button { class: "send-btn", aria_label: "Stop", title: "Stop", onclick: move |_| agent.stop(), "■" }
                } else {
                    button {
                        class: "send-btn",
                        aria_label: "Send",
                        title: "Send",
                        disabled: draft.read().trim().is_empty(),
                        onclick: move |_| send(),
                        "↑"
                    }
                }
            }
            div { class: "agent-composer-note",
                if provider == Provider::ChatGpt {
                    "Using ChatGPT plan · "
                    a { class: "link", href: USAGE_URL, "Manage usage" }
                } else {
                    "AI can be wrong. Check amounts and addresses before you approve."
                }
            }
        }
    }
}

#[component]
fn EntryView(entry: Entry) -> Element {
    let app = use_context::<AppState>();
    match entry {
        Entry::User(text) => rsx! { div { class: "msg user", "{text}" } },
        Entry::Agent(text) => rsx! { div { class: "msg agent", Markdown { text } } },
        Entry::Note(text) => rsx! { p { class: "msg-note", "{text}" } },
        Entry::Error(text) => rsx! { Alert { message: text } },
        Entry::Tool {
            label,
            status,
            detail,
            fix,
            ..
        } => {
            let (mark, class) = match status {
                Status::Running => ("", "tool"),
                Status::Asking => ("?", "tool asking"),
                Status::Done => ("✓", "tool done"),
                Status::Failed => ("✕", "tool failed"),
                Status::Declined => ("–", "tool"),
                Status::Blocked => ("⊘", "tool failed"),
            };
            rsx! {
                div { class,
                    if status == Status::Running {
                        span { class: "spin" }
                    } else {
                        span { class: "tool-mark", aria_hidden: "true", "{mark}" }
                    }
                    div { class: "grow",
                        "{label}"
                        if !detail.is_empty() {
                            span { class: "sub", "{detail}" }
                        }
                        match fix {
                            Some(Fix::Settings) => rsx! {
                                button { class: "text-btn", onclick: move |_| app.open(Sheet::AgentSettings), "Open agent settings" }
                            },
                            Some(Fix::Access(wallet)) => rsx! {
                                button {
                                    class: "text-btn",
                                    onclick: move |_| app.open(Sheet::AgentAccess(wallet.clone())),
                                    "Give access"
                                }
                            },
                            None => rsx! {},
                        }
                    }
                }
            }
        }
    }
}

// ---- approving ----------------------------------------------------------------------------------

fn quote_rows(quote: &Value) -> Vec<(&'static str, String)> {
    let part = |side: &str, key: &str| quote.get(side).map(|s| text(s, key)).unwrap_or_default();
    let mut rows = vec![];
    let mut add = |label, side: &str, key: &str| {
        let amount = part(side, key);
        if !amount.is_empty() {
            rows.push((
                label,
                format!("{} {}", trim_amount(&amount, 8), part(side, "symbol")),
            ));
        }
    };
    add("You pay", "from", "amount");
    add("You receive, about", "to", "expected_amount");
    add("At least", "to", "minimum_amount");
    let recipient = part("to", "recipient");
    if !recipient.is_empty() {
        rows.push(("Goes to", recipient));
    }
    let impact = text(quote, "price_impact_percent");
    if !impact.is_empty() {
        rows.push(("Price impact", format!("{impact}%")));
    }
    rows
}

#[component]
fn ApprovalCard() -> Element {
    let agent = use_context::<AgentState>();
    let Some(pending) = agent.pending.read().clone() else {
        return rsx! {};
    };
    let Pending {
        tool,
        rows,
        preview,
        inputs,
        ..
    } = pending.clone();
    let is_swap = tool == "swap_tokens";
    let heading = review::title(&tool);
    let warning = review::warning(&tool);
    let decline = {
        let pending = pending.clone();
        move |_| pending.answer(Decision::Decline)
    };
    let danger = matches!(
        tool.as_str(),
        "delete_wallet" | "view_seed_phrase" | "view_private_key"
    );
    rsx! {
        div { class: "panel approval", role: "group", aria_label: "{heading}",
            p { class: "eyebrow", "THE AGENT ASKS" }
            h3 { "{heading}" }
            for (index , (label , value)) in rows.into_iter().enumerate() {
                Detail { key: "{index}", label, value }
            }
            if let Some(text) = warning {
                Notice { warn: true, "⚠  {text}" }
            }
            if let Some(preview) = preview {
                if is_swap {
                    p { class: "eyebrow", "QUOTE" }
                    for (label , value) in quote_rows(&preview) {
                        Detail { key: "{label}", label: label.to_string(), value }
                    }
                    for (index , text) in strings(&preview, "warnings").into_iter().enumerate() {
                        Notice { key: "{index}", warn: true, "⚠  {text}" }
                    }
                } else {
                    ReviewView { review: preview }
                }
            }
            if inputs.is_empty() {
                button {
                    class: if danger { "danger" } else { "primary" },
                    onclick: {
                        let pending = pending.clone();
                        move |_| pending.answer(Decision::Approve(Value::Object(vec![])))
                    },
                    "Approve"
                }
            } else {
                SecretForm { inputs: inputs.to_vec() }
            }
            button { class: "secondary", onclick: decline, "Decline" }
        }
    }
}

/// Takes what only the user may know; it goes to the wallet and never to the model.
#[component]
fn SecretForm(inputs: Vec<SecretInput>) -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let fields: [Signal<String>; 4] = [use_secret(), use_secret(), use_secret(), use_secret()];
    // Each new password is typed twice, so an input takes one or two fields.
    let mut next = 0;
    let layout: Vec<(SecretInput, Signal<String>, Option<Signal<String>>)> = inputs
        .iter()
        .map(|input| {
            let first = fields[next];
            let second = input.is_new.then(|| fields[next + 1]);
            next += if input.is_new { 2 } else { 1 };
            (*input, first, second)
        })
        .collect();
    let submit = {
        let layout = layout.clone();
        move |_| {
            let mut typed = vec![];
            for (input, first, second) in &layout {
                let value = first.read().clone();
                if value.trim().chars().count() < input.least {
                    return app.toast(&match input.least {
                        1 => format!("Enter: {}.", input.label),
                        n => format!("{}: at least {n} characters.", input.label),
                    });
                }
                if second.is_some_and(|s| *s.read() != value) {
                    return app.toast(&format!("{}: the two entries differ.", input.label));
                }
                typed.push((input.name, Value::String(value)));
            }
            if let Some(pending) = agent.pending.peek().clone() {
                pending.answer(Decision::Approve(Value::object(typed)));
            }
        }
    };
    rsx! {
        for (input , first , second) in layout {
            Field { key: "{input.name}", label: input.label, value: first, kind: "password" }
            if let Some(second) = second {
                Field { label: format!("{} (again)", input.label), value: second, kind: "password" }
            }
        }
        p { class: "sub hint", "You type this into the wallet. The agent and the AI company do not see it." }
        button { class: "primary", onclick: submit, "Approve" }
    }
}

// ---- access and settings ------------------------------------------------------------------------

/// The wallet's password popup, for giving the agent access.
#[component]
pub fn AgentAccessSheet(wallet: String) -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let password = use_secret();
    let task = use_task();
    let name = wallet.clone();
    let submit = move |_| {
        if password.read().is_empty() {
            return app.toast("Enter the wallet password.");
        }
        agent.grant(app, &name, &password.read(), task);
    };
    let done = task.read().answer().is_some();
    use_effect(use_reactive!(|done| {
        if done {
            wipe(password);
            app.close();
        }
    }));
    let manual = agent.settings.read().manual_approval;
    rsx! {
        SheetFrame { title: "Approve this action",
            p { class: "sub", "Let the agent use · {wallet}" }
            Notice { "You enter the password only here. The app then keeps it in memory, until you remove the access or close the app, to carry out what the agent does. The AI never sees it: it is not in the chat and is not sent to the AI company." }
            if manual {
                Notice { "The agent can read this wallet's address, balances and history. You approve every transaction with one tap." }
            } else {
                Notice { warn: true, "⚠  Approvals are off, so the agent can spend everything in this wallet without asking you." }
            }
            PasswordField { value: password }
            TaskStatus { task, label: "Checking the password…" }
            button { class: "primary", disabled: task.read().is_busy(), onclick: submit, "Give the agent access" }
        }
    }
}

#[component]
fn Toggle(label: String, detail: String, on: bool, onchange: EventHandler<bool>) -> Element {
    rsx! {
        button {
            class: "toggle-row",
            role: "switch",
            aria_checked: "{on}",
            onclick: move |_| onchange.call(!on),
            span { class: "grow",
                strong { "{label}" }
                span { class: "sub", "{detail}" }
            }
            span { class: if on { "agent-switch on" } else { "agent-switch" }, aria_hidden: "true" }
        }
    }
}

fn effort_label(level: &str) -> String {
    match level {
        "xhigh" => "Very high".to_string(),
        "max" => "Maximum".to_string(),
        other => crate::fmt::humanize_key(other),
    }
}

#[component]
pub fn AgentSettingsSheet() -> Element {
    let app = use_context::<AppState>();
    let agent = use_context::<AgentState>();
    let settings = agent.settings.read().clone();
    let accounts = agent.accounts.read().clone();
    let access = app.agent_access.read().clone();
    let wallets = app.wallet_list();
    let mut adding = use_signal(|| false);
    let provider = agent.provider();
    let models: Vec<Model> = provider
        .and_then(|p| agent.models.read().get(&p).cloned())
        .and_then(Result::ok)
        .unwrap_or_default();
    let model = provider.and_then(|p| agent.model(p));
    let efforts = model
        .as_ref()
        .map(|m| m.efforts.clone())
        .unwrap_or_default();
    let effort = provider
        .and_then(|p| settings.efforts.get(&p).cloned())
        .filter(|e| efforts.contains(e))
        .unwrap_or_default();
    let missing = Provider::ALL.into_iter().any(|p| {
        !accounts.connected.contains(&p)
            && (p != Provider::ChatGpt || (CAN_SIGN_IN && SHOW_CHATGPT_SIGN_IN))
    });
    let secrets_on = settings.allowed.contains(&Permission::ReadSecrets);
    let web_on = settings.allowed.iter().any(|p| policy::is_web(*p));
    rsx! {
        SheetFrame { title: "Agent settings",
            if let Some(provider) = provider {
                p { class: "eyebrow", "MODEL" }
                if accounts.connected.len() > 1 {
                    div { class: "field",
                        label { r#for: "agent-provider", "Account" }
                        select {
                            id: "agent-provider",
                            onchange: move |e| {
                                if let Some(p) = Provider::parse(&e.value()) {
                                    agent.change(app, |s| s.provider = Some(p));
                                }
                            },
                            for p in accounts.connected.iter().copied() {
                                option { value: p.id(), selected: p == provider, "{p.label()}" }
                            }
                        }
                    }
                }
                div { class: "field",
                    label { r#for: "agent-model", "Model" }
                    select {
                        id: "agent-model",
                        disabled: models.is_empty(),
                        onchange: move |e| agent.change(app, |s| {
                            s.models.insert(provider, e.value());
                        }),
                        for m in models.iter() {
                            option {
                                value: "{m.id}",
                                selected: model.as_ref().is_some_and(|now| now.id == m.id),
                                "{m.name}"
                            }
                        }
                    }
                }
                if !efforts.is_empty() {
                    div { class: "field",
                        label { r#for: "agent-effort", "Thinking" }
                        select {
                            id: "agent-effort",
                            onchange: move |e| agent.change(app, |s| {
                                match e.value().as_str() {
                                    "" => s.efforts.remove(&provider),
                                    level => s.efforts.insert(provider, level.to_string()),
                                };
                            }),
                            option { value: "", selected: effort.is_empty(), "Standard" }
                            for level in efforts.iter() {
                                option { value: "{level}", selected: *level == effort, "{effort_label(level)}" }
                            }
                        }
                        p { class: "sub hint", "More thinking is slower and costs more, and helps with difficult tasks." }
                    }
                }
            }

            p { class: "eyebrow agent-section", "WALLETS THE AGENT CAN USE" }
            if wallets.is_empty() {
                p { class: "sub gap", "You have no wallets yet." }
            }
            for wallet in wallets.iter() {
                {
                    let name = wallet.name.clone();
                    let on = access.contains(&name);
                    rsx! {
                        div { key: "{name}", class: "list-link static",
                            ChainIcon { symbol: chain_symbol(wallet.chain).to_string() }
                            span { class: "grow",
                                strong { "{name}" }
                                span { class: "sub", if on { "Has access until you close the app" } else { "No access" } }
                            }
                            button {
                                class: "text-btn",
                                onclick: move |_| {
                                    if on {
                                        agent.revoke(app, &name);
                                    } else {
                                        app.open(Sheet::AgentAccess(name.clone()));
                                    }
                                },
                                if on { "Remove" } else { "Give access" }
                            }
                        }
                    }
                }
            }

            p { class: "eyebrow agent-section", "SECURITY" }
            Toggle {
                label: "Approve every transaction",
                detail: "Payments, swaps, signatures and changes wait for your tap. No password needed.",
                on: settings.manual_approval,
                onchange: move |on| agent.change(app, |s| s.manual_approval = on),
            }
            if !settings.manual_approval {
                Notice { warn: true, "⚠  The agent confirms transactions itself. A mistake, or a trick hidden in a token, an app or a website, can cost you everything in the wallets above. Only use this with small amounts." }
            }
            for permission in Permission::ALL {
                Toggle {
                    key: "{permission.id()}",
                    label: permission.label(),
                    detail: permission.detail(),
                    on: settings.allowed.contains(&permission),
                    onchange: move |on| {
                        agent.change(app, |s| {
                            s.allowed.retain(|p| *p != permission);
                            if on {
                                s.allowed.push(permission);
                            }
                        });
                        // A chat keeps the tools it started with.
                        if policy::is_web(permission) {
                            agent.new_chat();
                        }
                    },
                }
            }
            if web_on && crate::browser::AVAILABLE {
                Notice { "The agent can search the web and open sites in its own browser on this device, click through them and connect your wallets with WalletConnect. Recovery phrases and keys stay closed in these chats. What sites ask of your wallets follows \"Approve every transaction\": with it off, the agent decides and rejects what you did not ask for." }
            } else if web_on {
                Notice { "The agent can search and read web pages through the AI company. Recovery phrases and keys stay closed in these chats. To connect a dapp, copy the dapp's WalletConnect link into the chat." }
            }
            if secrets_on && !web_on {
                Notice { warn: true, "⚠  The agent can ask to read recovery phrases and keys. If you approve, they are sent to the AI company." }
            }

            p { class: "eyebrow agent-section", "ACCOUNTS" }
            for p in accounts.connected.iter().copied() {
                div { key: "{p.id()}", class: "list-link static",
                    span { class: "grow",
                        strong { "{p.label()}" }
                        if p == Provider::ChatGpt {
                            span { class: "sub",
                                "{accounts.email} "
                                a { class: "link", href: USAGE_URL, "Manage usage" }
                            }
                        } else {
                            span { class: "sub", "Saved on this device" }
                        }
                    }
                    button { class: "text-btn danger-text", onclick: move |_| agent.disconnect(app, p),
                        if p == Provider::ChatGpt { "Sign out" } else { "Remove" }
                    }
                }
            }
            if *adding.read() {
                Connect {}
            } else if missing {
                button { class: "secondary", onclick: move |_| adding.set(true), "Add another account" }
            }

            p { class: "eyebrow agent-section", "TURN OFF" }
            p { class: "sub gap", "Stops the agent, cuts its connections and removes its access to your wallets. Your accounts stay saved on this device." }
            button {
                class: "secondary",
                onclick: move |_| {
                    agent.turn_off(app);
                    app.close();
                },
                "Turn off the agent"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_is_summed_up() {
        let quote = agent_saifu_core::json::parse(
            r#"{"from":{"amount":"1.5","symbol":"SUI"},"to":{"symbol":"USDC","expected_amount":"1.40","minimum_amount":"1.38","recipient":"0x1"},"price_impact_percent":"0.10"}"#,
        )
        .unwrap();
        let rows = quote_rows(&quote);
        assert_eq!(rows[0], ("You pay", "1.5 SUI".to_string()));
        assert_eq!(rows[1], ("You receive, about", "1.4 USDC".to_string()));
        assert_eq!(rows[3], ("Goes to", "0x1".to_string()));
        assert_eq!(rows[4], ("Price impact", "0.10%".to_string()));
    }
}
